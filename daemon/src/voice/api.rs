//! The device side of ESPHome's native API: Home Assistant connects to this server.
//! Connections are always encrypted, because this API can open the microphone.
use super::proto::{Message, Writer};
use super::{Event, VoiceSettings};
use base64::Engine as _;
use snow::{Builder, TransportState};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc::Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
/// Reported to Home Assistant, which picks its behaviour by version.
pub const ESPHOME_VERSION: &str = "2025.9.0";
const MAX_CONNECTIONS: usize = 4;
const ACCEPT_INTERVAL: Duration = Duration::from_millis(100);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Home Assistant pings every 20 seconds.
const SILENCE_LIMIT: Duration = Duration::from_secs(90);

/// Message numbers from ESPHome's `api.proto`.
pub mod kind {
    pub const HELLO_REQUEST: u16 = 1;
    pub const HELLO_RESPONSE: u16 = 2;
    pub const AUTHENTICATION_REQUEST: u16 = 3;
    pub const AUTHENTICATION_RESPONSE: u16 = 4;
    pub const DISCONNECT_REQUEST: u16 = 5;
    pub const DISCONNECT_RESPONSE: u16 = 6;
    pub const PING_REQUEST: u16 = 7;
    pub const PING_RESPONSE: u16 = 8;
    pub const DEVICE_INFO_REQUEST: u16 = 9;
    pub const DEVICE_INFO_RESPONSE: u16 = 10;
    pub const LIST_ENTITIES_REQUEST: u16 = 11;
    pub const LIST_BINARY_SENSOR: u16 = 12;
    pub const LIST_SENSOR: u16 = 16;
    pub const LIST_SWITCH: u16 = 17;
    pub const LIST_TEXT_SENSOR: u16 = 18;
    pub const LIST_ENTITIES_DONE: u16 = 19;
    pub const SUBSCRIBE_STATES: u16 = 20;
    pub const BINARY_SENSOR_STATE: u16 = 21;
    pub const SENSOR_STATE: u16 = 25;
    pub const SWITCH_STATE: u16 = 26;
    pub const TEXT_SENSOR_STATE: u16 = 27;
    pub const SWITCH_COMMAND: u16 = 33;
    pub const LIST_NUMBER: u16 = 49;
    pub const NUMBER_STATE: u16 = 50;
    pub const NUMBER_COMMAND: u16 = 51;
    pub const LIST_SELECT: u16 = 52;
    pub const SELECT_STATE: u16 = 53;
    pub const SELECT_COMMAND: u16 = 54;
    pub const LIST_BUTTON: u16 = 61;
    pub const BUTTON_COMMAND: u16 = 62;
    pub const LIST_MEDIA_PLAYER: u16 = 63;
    pub const MEDIA_PLAYER_STATE: u16 = 64;
    pub const MEDIA_PLAYER_COMMAND: u16 = 65;
    pub const SUBSCRIBE_VOICE: u16 = 89;
    pub const VOICE_REQUEST: u16 = 90;
    pub const VOICE_RESPONSE: u16 = 91;
    pub const VOICE_EVENT: u16 = 92;
    pub const VOICE_AUDIO: u16 = 106;
    pub const VOICE_TIMER: u16 = 115;
    pub const ANNOUNCE_REQUEST: u16 = 119;
    pub const ANNOUNCE_FINISHED: u16 = 120;
    pub const CONFIGURATION_REQUEST: u16 = 121;
    pub const CONFIGURATION_RESPONSE: u16 = 122;
    pub const SET_CONFIGURATION: u16 = 123;
}

/// One encrypted connection to Home Assistant. Dropping all copies does not close it; `close` does.
#[derive(Clone)]
pub struct Connection {
    pub id: usize,
    inner: Arc<Mutex<(TcpStream, TransportState)>>,
}

impl Connection {
    pub fn send(&self, kind: u16, message: Writer) {
        let mut plain = Vec::with_capacity(message.0.len() + 4);
        plain.extend(kind.to_be_bytes());
        plain.extend((message.0.len() as u16).to_be_bytes());
        plain.extend(message.0);
        let mut frame = vec![0; plain.len() + 16];
        let mut inner = self.inner.lock().unwrap();
        let (stream, noise) = &mut *inner;
        let sent = noise.write_message(&plain, &mut frame).map_err(Error::other).and_then(|length| write_frame(stream, &frame[..length]));
        if sent.is_err() {
            // The reading side notices and reports the end of the connection.
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn close(&self) {
        let _ = self.inner.lock().unwrap().0.shutdown(Shutdown::Both);
    }

    fn decrypt(&self, frame: &[u8]) -> Result<(u16, Vec<u8>)> {
        let mut plain = vec![0; frame.len()];
        let length = self.inner.lock().unwrap().1.read_message(frame, &mut plain).map_err(Error::other)?;
        if length < 4 {
            return Err(ErrorKind::InvalidData.into());
        }
        plain.truncate(length);
        Ok((u16::from_be_bytes([plain[0], plain[1]]), plain.split_off(4)))
    }
}

/// The 32 bytes behind a key as Home Assistant shows it.
pub fn decode_key(key: &str) -> Option<[u8; 32]> {
    base64::engine::general_purpose::STANDARD.decode(key).ok()?.try_into().ok()
}

pub fn new_key() -> String {
    let mut key = [0; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    base64::engine::general_purpose::STANDARD.encode(key)
}

/// Accepts connections until dropped.
pub struct Server {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(settings: &VoiceSettings, events: Sender<Event>) -> std::result::Result<Server, String> {
    let key = decode_key(&settings.key).ok_or("The voice encryption key in the settings is not valid")?;
    let listener = TcpListener::bind(("0.0.0.0", settings.port)).map_err(|error| format!("Could not listen on port {}: {error}", settings.port))?;
    listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    let identity = format!("\x01{}\0{}\0", settings.node_name(), settings.mac.replace(':', "").to_lowercase());
    let open = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = thread::spawn(move || {
        let mut id = 0;
        while !stopped.load(Ordering::Acquire) {
            let Ok((stream, _)) = listener.accept() else {
                thread::sleep(ACCEPT_INTERVAL);
                continue;
            };
            id += 1;
            if open.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                open.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let (events, identity, open) = (events.clone(), identity.clone(), open.clone());
            thread::spawn(move || {
                match handshake(stream, id, &key, identity.as_bytes()) {
                    Ok((stream, connection)) => {
                        let _ = events.send(Event::Connected(connection.clone()));
                        if let Err(error) = read_messages(stream, &connection, &events) {
                            log::debug!("Voice connection ended: {error}");
                        }
                        connection.close();
                        let _ = events.send(Event::Disconnected(id));
                    }
                    Err(error) => log::warn!("Refused a voice connection: {error}"),
                }
                open.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
    Ok(Server { stop, thread: Some(thread) })
}

fn read_frame(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut header = [0; 3];
    stream.read_exact(&mut header)?;
    if header[0] != 1 {
        // Answer in the way that makes Home Assistant ask for the key.
        let _ = write_frame(stream, b"\x01Bad indicator byte");
        return Err(Error::new(ErrorKind::InvalidData, "the client did not use encryption"));
    }
    let mut frame = vec![0; u16::from_be_bytes([header[1], header[2]]).into()];
    stream.read_exact(&mut frame)?;
    Ok(frame)
}

fn write_frame(stream: &mut TcpStream, frame: &[u8]) -> Result<()> {
    let length = u16::try_from(frame.len()).map_err(Error::other)?.to_be_bytes();
    let mut data = vec![1, length[0], length[1]];
    data.extend_from_slice(frame);
    stream.write_all(&data)
}

fn handshake(mut stream: TcpStream, id: usize, key: &[u8; 32], identity: &[u8]) -> Result<(TcpStream, Connection)> {
    // On macOS a connection takes this over from the listener.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let hello = read_frame(&mut stream)?;
    write_frame(&mut stream, identity)?;

    let mut prologue = b"NoiseAPIInit".to_vec();
    prologue.extend((hello.len() as u16).to_be_bytes());
    prologue.extend(hello);
    let builder = Builder::new(NOISE.parse().map_err(Error::other)?);
    let mut noise = builder.prologue(&prologue).and_then(|builder| builder.psk(0, key)).and_then(Builder::build_responder).map_err(Error::other)?;

    let request = read_frame(&mut stream)?;
    let mut buffer = [0; 256];
    if request.first() != Some(&0) || request.len() > buffer.len() || noise.read_message(&request[1..], &mut buffer).is_err() {
        write_frame(&mut stream, b"\x01Handshake MAC failure")?;
        return Err(Error::new(ErrorKind::PermissionDenied, "the client has a different encryption key"));
    }
    let length = noise.write_message(&[], &mut buffer[1..]).map_err(Error::other)?;
    buffer[0] = 0;
    write_frame(&mut stream, &buffer[..=length])?;
    stream.set_read_timeout(Some(SILENCE_LIMIT))?;
    let noise = noise.into_transport_mode().map_err(Error::other)?;
    let writer = stream.try_clone()?;
    Ok((stream, Connection { id, inner: Arc::new(Mutex::new((writer, noise))) }))
}

fn read_messages(mut stream: TcpStream, connection: &Connection, events: &Sender<Event>) -> Result<()> {
    loop {
        let (kind, data) = connection.decrypt(&read_frame(&mut stream)?)?;
        if Message::parse(&data).is_none() {
            return Err(ErrorKind::InvalidData.into());
        }
        match kind {
            kind::PING_REQUEST => connection.send(kind::PING_RESPONSE, Writer::new()),
            kind::AUTHENTICATION_REQUEST => connection.send(kind::AUTHENTICATION_RESPONSE, Writer::new()),
            kind::DISCONNECT_REQUEST => {
                connection.send(kind::DISCONNECT_RESPONSE, Writer::new());
                return Ok(());
            }
            _ => events.send(Event::Message(connection.id, kind, data)).map_err(|error| Error::other(error.to_string()))?,
        }
    }
}
