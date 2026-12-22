//! Checks the voice satellite with Home Assistant's own ESPHome library and real sound devices.
//! Needs macOS, ffmpeg, the BlackHole 2ch loopback device and Python with aioesphomeapi:
//!   PYTHON=<python> cargo run --example voice_check -- <output folder>
//! Everything plays into BlackHole, so the room stays quiet and is not recorded.
#[path = "support/driver.rs"]
mod driver;
#[path = "support/service.rs"]
mod service;
#[path = "support/mock.rs"]
mod mock;
use driver::{Step, act, after, play, shot, tap, until};
use rosebud::{Voice, settings::Settings};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

const PORT: u16 = 16053;
const LOOPBACK: &str = "BlackHole 2ch";
const TALK: (f32, f32) = (512., 560.);

struct Client {
    child: Child,
    input: Mutex<ChildStdin>,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Client {
    fn start(key: &str) -> Self {
        let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/support/voice_client.py");
        let mut child = Command::new(python).args([script, &PORT.to_string(), key]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (input, output) = (Mutex::new(child.stdin.take().unwrap()), child.stdout.take().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let list = seen.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                println!("  client: {line}");
                list.lock().unwrap().push(serde_json::from_str(&line).unwrap());
            }
        });
        Self { child, input, seen }
    }

    fn send(&self, line: &str) {
        writeln!(self.input.lock().unwrap(), "{line}").unwrap();
    }

    /// Removes and returns the first report that has all of these values.
    fn take(&self, wanted: &Value) -> bool {
        let mut seen = self.seen.lock().unwrap();
        let found = seen.iter().position(|report| wanted.as_object().unwrap().iter().all(|(key, value)| report[key] == *value));
        found.map(|index| seen.drain(..=index)).is_some()
    }
}

/// Plays a file or speech into the loopback, as if someone spoke.
fn speak(text: &'static str) {
    std::thread::spawn(move || {
        let file = std::env::temp_dir().join(format!("rosebush-voice-{}.aiff", std::process::id()));
        assert!(Command::new("say").args(["-v", "Samantha", "-o"]).arg(&file).arg(text).status().unwrap().success());
        let devices = Command::new("ffmpeg").args(["-hide_banner", "-f", "lavfi", "-i", "anullsrc=d=0.1", "-list_devices", "true", "-f", "audiotoolbox", "-"]).output().unwrap();
        let devices = String::from_utf8_lossy(&devices.stderr).into_owned();
        let line = devices.lines().find(|line| line.contains(LOOPBACK)).expect("the BlackHole 2ch device");
        let index = line.split('[').filter_map(|part| part.split(']').next()?.trim().parse::<usize>().ok()).next().unwrap();
        let played = Command::new("ffmpeg").args(["-loglevel", "error", "-i"]).arg(&file).args(["-af", "apad=pad_dur=0.5", "-f", "audiotoolbox", "-audio_device_index", &index.to_string(), "-"]).status();
        assert!(played.unwrap().success());
        let _ = std::fs::remove_file(file);
    });
}

/// Taps the loopback in the open list of sound devices.
fn choose(ui: &rosebud::MainWindow, names: &ModelRc<SharedString>) {
    let index = names.iter().position(|name| name == LOOPBACK).expect("the BlackHole 2ch device");
    tap(ui, 700., 24. + 150. + 24. + 56. * (index + 1) as f32);
}

/// What the service has saved.
fn saved() -> rosebush::settings::VoiceSettings {
    let file = rosebush_protocol::data_directory().join("daemon.json");
    serde_json::from_slice::<rosebush::settings::Settings>(&std::fs::read(file).unwrap()).unwrap().voice
}

fn main() {
    service::run_if_asked();
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let data = std::env::temp_dir().join(format!("rosebush-voice-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings { notification_port: 18125, ..Default::default() };
    settings.voice.port = PORT;
    // Stay out of sight of a real Home Assistant on this network.
    settings.voice.discoverable = false;
    // The check picks the real ones on the display.
    settings.voice.microphone = "Unplugged".into();
    settings.voice.speaker = "Unplugged".into();
    let home = mock::Mock::start(0);
    settings.save(&data.join("rosebush")).unwrap();
    Settings { home_assistant_url: home.url.clone(), home_assistant_token: mock::TOKEN.into(), ..Default::default() }.save().unwrap();
    let service = service::Service::start();

    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();
    let client = Arc::new(Client::start(&settings.voice.key));

    let send = |line: &'static str| {
        let client = client.clone();
        act(move |_| client.send(line))
    };
    let expect = |what: &'static str, wanted: Value| {
        let client = client.clone();
        until(what, move |_| client.take(&wanted))
    };
    let phase = |wanted: &'static str| until(wanted, move |ui| ui.global::<Voice>().get_phase() == wanted);
    let idle = || until("idle", |ui| ui.global::<Voice>().get_phase() == "");
    let talk = || act(|ui| tap(ui, TALK.0, TALK.1));

    let paired = home.clone();
    let mac = settings.voice.mac.clone();
    let mut steps: Vec<Step> = vec![
        until("the service", |ui| ui.global::<Voice>().get_wake_words().row_count() > 1),
        // Before Home Assistant is there, the button explains what to do.
        // Only the first page has the talk button.
        act(|ui| ui.set_page(1)),
        talk(),
        act(|ui| assert_eq!((ui.global::<Voice>().get_note().as_str(), ui.global::<Voice>().get_phase().as_str()), ("", ""), "no talk button on Today")),
        act(|ui| ui.set_page(0)),
        talk(),
        until("a hint", |ui| ui.global::<Voice>().get_note().contains("Add this display")),
        shot("voice-01-hint"),
        act(|ui| tap(ui, 512., 480.)),
        send("connect"),
        expect("plaintext is refused", json!({"event": "refused", "client": "plaintext"})),
        expect("a wrong key is refused", json!({"event": "refused", "client": "wrong-key", "kind": "InvalidEncryptionKeyAPIError"})),
        expect("device", json!({"event": "device", "friendly": "Rosebush", "mac": mac, "features": 61, "entities": ["MediaPlayerInfo"]})),
        expect("wake words", json!({"event": "wake-words", "active": ["okay_nabu"]})),
        until("connected", |ui| ui.global::<Voice>().get_connected()),
        shot("voice-02-ready"),
        // Choose the sound devices.
        until("missing microphone", |ui| ui.global::<Voice>().get_note() == "There is no microphone called Unplugged"),
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 244.)),
        shot("voice-11-sound"),
        act(|ui| tap(ui, 880., 379.)),
        until("microphones", |ui| ui.global::<Voice>().get_microphones().row_count() > 0),
        shot("voice-12-microphones"),
        act(|ui| choose(ui, &ui.global::<Voice>().get_microphones())),
        act(|ui| tap(ui, 880., 472.)),
        after(600, |ui| choose(ui, &ui.global::<Voice>().get_speakers())),
        act(|_| {
            let saved = saved();
            assert_eq!((saved.microphone.as_str(), saved.speaker.as_str()), (LOOPBACK, LOOPBACK));
        }),
        shot("voice-13-chosen"),
        act(|ui| tap(ui, 40., 39.)),
        // By wake word, with a spoken reply that asks something back.
        // The request follows without a pause, and its first words must arrive too.
        after(1500, |_| speak("Okay Nabu, turn on the kitchen light please.")),
        expect("wake word", json!({"event": "start", "phrase": "Okay Nabu", "volume": 1.0})),
        phase("listening"),
        shot("voice-03-listening"),
        after(2500, |_| {}),
        send("sound"),
        {
            let client = client.clone();
            until("speech reaches Home Assistant", move |_| {
                client.seen.lock().unwrap().iter().any(|report| report["event"] == "sound" && report["speech"].as_i64() > Some(1300))
            })
        },
        send("hear turn on the kitchen light"),
        phase("thinking"),
        shot("voice-04-thinking"),
        send("ask Which kitchen light do you mean?"),
        phase("speaking"),
        shot("voice-05-speaking"),
        act(|ui| assert_eq!(ui.global::<Voice>().get_reply(), "Which kitchen light do you mean?")),
        expect("the reply ends", json!({"event": "finished", "success": true})),
        expect("the follow-up", json!({"event": "start", "phrase": "Okay Nabu"})),
        send("hear the ceiling one"),
        send("reply Done."),
        expect("the second reply ends", json!({"event": "finished"})),
        idle(),
        // By touch, then stopped by touch. Late events of the stopped run change nothing.
        talk(),
        expect("tap", json!({"event": "start", "phrase": null})),
        phase("listening"),
        after(500, |ui| tap(ui, 512., 480.)),
        expect("stopped", json!({"event": "stop"})),
        idle(),
        send("reply Too late"),
        after(600, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "", "a stopped run stays stopped")),
        // Nothing understood.
        talk(),
        expect("tap", json!({"event": "start"})),
        send("misheard"),
        until("apology", |ui| ui.global::<Voice>().get_note() == "Sorry, I did not hear that."),
        idle(),
        // Announcement, timer.
        send("announce Dinner is ready"),
        phase("speaking"),
        expect("announcing", json!({"event": "media", "state": 4})),
        shot("voice-06-announcement"),
        expect("announced", json!({"event": "announced", "success": true})),
        idle(),
        send("unreachable Sound from an address only Home Assistant can reach"),
        expect("sound found anyway", json!({"event": "announced", "success": true})),
        idle(),
        send("broken No such sound"),
        expect("failure is reported", json!({"event": "announced", "success": false})),
        idle(),
        send("timer pizza"),
        phase("ringing"),
        shot("voice-07-timer"),
        act(|ui| assert_eq!(ui.global::<Voice>().get_reply(), "Your pizza timer is done")),
        act(|ui| tap(ui, 512., 480.)),
        idle(),
        // Media player.
        send("music"),
        expect("playing", json!({"event": "media", "state": 2})),
        send("record"),
        {
            let client = client.clone();
            until("the speaker plays the 330 Hz tone", move |_| {
                client.seen.lock().unwrap().iter().any(|report| report["event"] == "recorded" && report["loudness"].as_i64() > Some(200) && report["tone"].as_f64().is_some_and(|tone| (tone - 330.).abs() <= 10.))
            })
        },
        send("media PAUSE"),
        expect("paused", json!({"event": "media", "state": 3})),
        send("media PLAY"),
        expect("playing again", json!({"event": "media", "state": 2})),
        send("volume 0.4"),
        expect("volume", json!({"event": "media", "volume": 0.4})),
        send("media MUTE"),
        expect("muted", json!({"event": "media", "muted": true})),
        send("media STOP"),
        expect("stopped", json!({"event": "media", "state": 1})),
        // Settings, from Home Assistant and on the display.
        send("wake-word hey_jarvis"),
        until("new wake word", |ui| ui.global::<Voice>().get_wake_phrase() == "Hey Jarvis"),
        act(|_| {
            let saved = saved();
            assert_eq!((saved.wake_word.as_str(), saved.volume), ("hey_jarvis", 0.4));
        }),
        send("media UNMUTE"),
        after(1500, |_| speak("Hey Jarvis.")),
        expect("the new wake word", json!({"event": "start", "phrase": "Hey Jarvis"})),
        send("hear nothing"),
        send("end"),
        idle(),
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 314.)),
        shot("voice-08-settings"),
        act(|ui| tap(ui, 934., 286.)),
        act(|_| assert!(saved().microphone_muted)),
        act(|ui| tap(ui, 40., 39.)),
        talk(),
        until("muted hint", |ui| ui.global::<Voice>().get_note().contains("muted")),
        // Off means off: the connection closes and nothing answers.
        act(|ui| {
            ui.global::<Voice>().set_enabled(false);
            ui.global::<Voice>().invoke_changed_setting();
        }),
        expect("connection closed", json!({"event": "closed"})),
        act(|_| assert!(std::net::TcpStream::connect(("127.0.0.1", PORT)).is_err())),
        act(|ui| {
            ui.global::<Voice>().set_enabled(true);
            ui.global::<Voice>().invoke_changed_setting();
        }),
        act(|_| assert!(std::net::TcpStream::connect(("127.0.0.1", PORT)).is_ok(), "on again")),
    ];
    // One tap adds the display to Home Assistant, key included.
    let key = settings.voice.key.clone();
    steps.extend([
        act(|ui| assert!(!ui.global::<Voice>().get_connected())),
        act(|ui| tap(ui, 920., 46.)),
        shot("voice-09-pair"),
        act(move |ui| {
            home.take_calls();
            tap(ui, 860., 68.);
        }),
        until("added", |ui| ui.global::<Voice>().get_pair_status().starts_with("Added")),
        shot("voice-10-paired"),
    ]);
    steps.push(act(move |_| {
        let calls = paired.take_calls();
        assert_eq!(calls[0].0, "flow");
        assert_eq!(calls[1], ("flow/f1".into(), json!({"host": "127.0.0.1", "port": PORT})));
        assert_eq!(calls[2], ("flow/f1".into(), json!({"noise_psk": key})));
    }));
    play(&ui, steps);
    drop(app);
    drop(service);
    if let Ok(mut client) = Arc::try_unwrap(client) {
        let _ = client.child.kill();
    }
    std::fs::remove_dir_all(data).unwrap();
}

