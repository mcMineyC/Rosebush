//! Home Assistant for the apps. They never see the access token.
use super::Message;
use crate::voice::Dictated;
use rosebush_protocol::describe;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::{WebSocket, stream::MaybeTlsStream};

const TIMEOUT: Duration = Duration::from_secs(8);
const POLL: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(70);
/// For one sentence and the recognition of it.
const LISTENING_LIMIT: Duration = Duration::from_secs(45);

/// The address and the token, which the display keeps.
#[derive(Clone, Default, PartialEq)]
pub struct Access {
    url: String,
    token: String,
}

enum Failure {
    /// Trying again could get this address banned.
    Rejected,
    Other(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Rejected => "Home Assistant refused the access token".into(),
            Failure::Other(error) => error,
        }
    }
}

impl Access {
    pub fn load(folder: &Path) -> Option<Self> {
        let settings: Value = serde_json::from_slice(&std::fs::read(folder.join("settings.json")).ok()?).ok()?;
        let text = |name: &str| settings[name].as_str().map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
        Some(Self { url: text("home_assistant_url")?.trim_end_matches('/').to_owned(), token: text("home_assistant_token")? })
    }

    fn post(&self, path: &str, data: &Value) -> Result<Value, String> {
        let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(describe)?;
        let answer = client.post(format!("{}{path}", self.url)).bearer_auth(&self.token).json(data).send().and_then(reqwest::blocking::Response::error_for_status);
        answer.and_then(reqwest::blocking::Response::json).map_err(describe)
    }

    pub fn call_service(&self, domain: &str, service: &str, data: &Value) -> Result<Value, String> {
        let is_name = |name: &str| !name.is_empty() && name.chars().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_');
        if !is_name(domain) || !is_name(service) {
            return Err("That is not the name of an action".into());
        }
        let data = if data.is_null() { &json!({}) } else { data };
        self.post(&format!("/api/services/{domain}/{service}"), data).map_err(|error| format!("{domain}.{service} failed: {error}"))
    }

    /// The preferred assistant.
    fn pipeline(session: &mut Session) -> Result<Value, String> {
        let mut list = session.call(json!({"type": "assist_pipeline/pipeline/list"}))?;
        let preferred = list["preferred_pipeline"].take();
        let pipelines = list["pipelines"].as_array_mut().map(std::mem::take).unwrap_or_default();
        pipelines.into_iter().find(|pipeline| pipeline["id"] == preferred).ok_or_else(|| "Home Assistant has no assistant".into())
    }

    /// The address of a sound with the assistant's voice.
    pub fn speech(&self, text: &str) -> Result<String, String> {
        let pipeline = Self::pipeline(&mut Session::open(self)?)?;
        let engine = pipeline["tts_engine"].as_str().ok_or("The assistant in Home Assistant has no voice")?;
        let mut request = json!({"engine_id": engine, "message": text, "cache": true});
        if let Some(language) = pipeline["tts_language"].as_str() {
            request["language"] = language.into();
        }
        if let Some(voice) = pipeline["tts_voice"].as_str() {
            request["options"] = json!({"voice": voice});
        }
        let answer = self.post("/api/tts_get_url", &request)?;
        answer["path"].as_str().map(|path| format!("{}{path}", self.url)).or_else(|| answer["url"].as_str().map(str::to_owned)).ok_or_else(|| "Home Assistant did not speak".into())
    }

    /// Sends the sound to the assistant's speech recognition until it notices the end of the sentence.
    /// `listen` opens the microphone, when everything else is ready.
    pub fn transcribe(&self, listen: impl FnOnce() -> Result<Receiver<Dictated>, String>) -> Result<String, String> {
        let mut session = Session::open(self)?;
        let id = session.send(json!({"type": "assist_pipeline/run", "start_stage": "stt", "end_stage": "stt", "input": {"sample_rate": 16_000}}))?;
        let since = Instant::now();
        let (mut handler, mut sound, mut listen) = (None, None, Some(listen));
        session.wait_for(Duration::from_millis(10))?;
        while since.elapsed() < LISTENING_LIMIT {
            if let Some(message) = session.read()?
                && message["id"] == id
            {
                if message["success"] == false {
                    return Err(message.pointer("/error/message").and_then(Value::as_str).unwrap_or("Home Assistant could not listen").into());
                }
                let data = &message["event"]["data"];
                match message["event"]["type"].as_str().unwrap_or_default() {
                    "run-start" => {
                        handler = data["runner_data"]["stt_binary_handler_id"].as_u64().map(|id| id as u8);
                        if let Some(listen) = listen.take() {
                            sound = Some(listen()?);
                        }
                    }
                    // It heard the end of the sentence, so the microphone can go.
                    "stt-vad-end" => sound = None,
                    "stt-end" => return Ok(data["stt_output"]["text"].as_str().unwrap_or_default().trim().to_owned()),
                    "error" if data["code"] == "stt-no-text-recognized" => return Ok(String::new()),
                    "error" => return Err(data["message"].as_str().unwrap_or("Home Assistant could not understand it").into()),
                    _ => {}
                }
            }
            let (Some(handler), Some(blocks)) = (handler, &sound) else { continue };
            let mut chunk = vec![handler];
            let mut over = false;
            loop {
                match blocks.try_recv() {
                    Ok(Dictated::Sound(block)) => chunk.extend(block.iter().flat_map(|sample| sample.to_le_bytes())),
                    Ok(Dictated::End) => {
                        over = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Err("Cancelled".into()),
                }
            }
            if chunk.len() > 1 {
                session.send_sound(chunk)?;
            }
            if over {
                // An empty message ends the sound.
                session.send_sound(vec![handler])?;
                sound = None;
            }
        }
        Err("Home Assistant did not answer in time".into())
    }
}

struct Session {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    last_id: u64,
}

impl Session {
    fn open(access: &Access) -> Result<Self, Failure> {
        let mut url = reqwest::Url::parse(&access.url).map_err(|error| error.to_string())?;
        let host = url.host_str().ok_or_else(|| "The address has no host name".to_owned())?.trim_matches(['[', ']']).to_owned();
        let addresses = (host.as_str(), url.port_or_known_default().unwrap_or(8123)).to_socket_addrs().map_err(|error| format!("Could not find Home Assistant: {error}"))?;
        let mut stream = Err("Could not find Home Assistant".to_owned());
        for address in addresses {
            stream = TcpStream::connect_timeout(&address, TIMEOUT).map_err(|error| format!("Could not reach Home Assistant: {error}"));
            if stream.is_ok() {
                break;
            }
        }
        let stream = stream?;
        stream.set_read_timeout(Some(TIMEOUT)).and_then(|()| stream.set_write_timeout(Some(TIMEOUT))).map_err(|error| error.to_string())?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|()| "Could not build the websocket address".to_owned())?;
        url.set_path(&format!("{}/api/websocket", url.path().trim_end_matches('/')));
        let (socket, _) = tungstenite::client_tls(url.as_str(), stream).map_err(|error| format!("Could not open the websocket: {error}"))?;
        let mut session = Self { socket, last_id: 0 };
        let mut answer = || session.read()?.ok_or_else(|| "Home Assistant did not answer".to_owned());
        answer()?;
        session.write(tungstenite::Message::text(json!({"type": "auth", "access_token": access.token}).to_string()))?;
        match session.read()?.unwrap_or_default()["type"].as_str() {
            Some("auth_ok") => Ok(session),
            Some("auth_invalid") => Err(Failure::Rejected),
            _ => Err(Failure::Other("Home Assistant sent an unexpected answer".into())),
        }
    }

    fn write(&mut self, message: tungstenite::Message) -> Result<(), String> {
        self.socket.send(message).map_err(|error| format!("Home Assistant connection lost: {error}"))
    }

    fn send(&mut self, mut command: Value) -> Result<u64, String> {
        self.last_id += 1;
        command["id"] = self.last_id.into();
        self.write(tungstenite::Message::text(command.to_string()))?;
        Ok(self.last_id)
    }

    fn send_sound(&mut self, chunk: Vec<u8>) -> Result<(), String> {
        self.write(tungstenite::Message::binary(chunk))
    }

    /// The next message, or `None` when nothing comes in time.
    fn read(&mut self) -> Result<Option<Value>, String> {
        loop {
            match self.socket.read() {
                Ok(tungstenite::Message::Text(text)) => return serde_json::from_str(&text).map(Some).map_err(|error| format!("Home Assistant sent invalid data: {error}")),
                Ok(tungstenite::Message::Close(_)) => return Err("Home Assistant closed the connection".into()),
                Ok(_) => {}
                Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(error) => return Err(format!("Home Assistant connection lost: {error}")),
            }
        }
    }

    /// Waits for the result. Everything before it is dropped, so call this only before subscribing.
    fn call(&mut self, command: Value) -> Result<Value, String> {
        let id = self.send(command)?;
        loop {
            let mut message = self.read()?.ok_or_else(|| "Home Assistant did not answer in time".to_owned())?;
            if message["type"] == "result" && message["id"] == id {
                return if message["success"] == true { Ok(message["result"].take()) } else { Err(message.pointer("/error/message").and_then(Value::as_str).unwrap_or("Request refused").into()) };
            }
        }
    }

    fn wait_for(&self, time: Duration) -> Result<(), String> {
        match self.socket.get_ref() {
            MaybeTlsStream::Plain(stream) => stream.set_read_timeout(Some(time)),
            MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(Some(time)),
            _ => Ok(()),
        }
        .map_err(|error| error.to_string())
    }
}

/// Follows all states until dropped.
pub struct Watch {
    stopped: Arc<AtomicBool>,
    pub access: Access,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl Watch {
    pub fn start(access: Access, host: Sender<Message>) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let watch = Self { stopped: stopped.clone(), access: access.clone() };
        thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match follow(&access, &host, &stopped) {
                    Ok(()) => return,
                    Err(Failure::Rejected) => return log::error!("No states for the apps: Home Assistant refused the access token"),
                    Err(Failure::Other(error)) => log::warn!("No states for the apps: {error}"),
                }
                thread::sleep(RETRY);
            }
        });
        watch
    }
}

fn follow(access: &Access, host: &Sender<Message>, stopped: &AtomicBool) -> Result<(), Failure> {
    let mut session = Session::open(access)?;
    // Changes that arrive before the subscription has its answer are in the states, which come after it.
    session.call(json!({"type": "subscribe_events", "event_type": "state_changed"}))?;
    let id = session.send(json!({"type": "get_states"}))?;
    session.wait_for(POLL)?;
    let (mut heard, mut pinged) = (Instant::now(), Instant::now());
    let mut early = Vec::new();
    let mut complete = false;
    while !stopped.load(Ordering::Acquire) {
        if let Some(mut message) = session.read()? {
            heard = Instant::now();
            if message["id"] == id && message["type"] == "result" {
                let states = message["result"].as_array_mut().map(std::mem::take).unwrap_or_default();
                let _ = host.send(Message::States { states, all: true });
                early.drain(..).for_each(|states| drop(host.send(Message::States { states, all: false })));
                complete = true;
            } else if message["event"]["event_type"] == "state_changed" {
                let mut data = message["event"]["data"].take();
                let states = vec![match data["new_state"].take() {
                    // It is gone.
                    Value::Null => json!({"entity_id": data["entity_id"], "state": null}),
                    state => state,
                }];
                if complete { drop(host.send(Message::States { states, all: false })) } else { early.push(states) }
            }
        }
        if heard.elapsed() > SILENCE_LIMIT {
            return Err(Failure::Other("Home Assistant stopped answering".into()));
        }
        if pinged.elapsed() > PING_EVERY {
            pinged = Instant::now();
            session.send(json!({"type": "ping"}))?;
        }
    }
    Ok(())
}
