//! Checks the Sendspin player with the library that Music Assistant uses, Home Assistant's ESPHome
//! library, and a real sound device. Needs macOS, ffmpeg, the BlackHole 2ch loopback device and
//! Python with aiosendspin[server] and aioesphomeapi:
//!   PYTHON=<python> cargo run --example sendspin_check -- <output folder>
//! Everything plays into BlackHole, so the room stays quiet.
#[path = "support/driver.rs"]
mod driver;
#[path = "support/helper.rs"]
mod helper;
#[path = "support/service.rs"]
mod service;
use driver::{Step, act, after, play, shot, tap, to_the_end, until};
use helper::Helper;
use rosebud::{Alerts, MainWindow, Player, Setup, Sounds, Voice, settings::Settings};
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

const VOICE_PORT: u16 = 16054;
const PORT: u16 = 18928;
const REMOTE_PORT: u16 = 16600;
const LOOPBACK: &str = "BlackHole 2ch";

fn saved() -> rosebush::settings::Settings {
    let file = rosebush_protocol::data_directory().join("daemon.json");
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

/// Sends lines to the remote control for the music, the way Home Assistant's MPD integration does, and
/// checks that the answers contain all of this.
fn remote(password: &str, lines: &'static [&'static str], wanted: &'static [&'static str]) -> Step {
    let password = password.to_owned();
    act(move |_| {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", REMOTE_PORT)).unwrap();
        stream.write_all(format!("password \"{password}\"\n{}\nclose\n", lines.join("\n")).as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("OK MPD "), "{answer}");
        for wanted in wanted {
            assert!(answer.contains(wanted), "{lines:?} should answer {wanted}: {answer}");
        }
    })
}

/// Sends three seconds of sound to the page behind the QR code, the way a phone does.
fn upload(name: &'static str, sound: &'static str) -> Step {
    act(move |ui| {
        let file = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
        let made = std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", sound, "-t", "3"]).arg(&file).status();
        assert!(made.unwrap().success());
        let address = format!("{}file?name={name}", ui.global::<Sounds>().get_upload_address());
        let answer = reqwest::blocking::Client::new().post(address).body(std::fs::read(&file).unwrap()).send().unwrap();
        assert_eq!((answer.status().as_u16(), answer.text().unwrap().as_str()), (200, "null"));
        std::fs::remove_file(file).unwrap();
    })
}

/// Waits until the cover on the screen has this colour: 0 for red, 1 for green, 2 for blue.
fn cover(what: &'static str, colour: usize) -> Step {
    until(what, move |ui| shows_cover(ui, colour))
}

fn shows_cover(ui: &MainWindow, colour: usize) -> bool {
    let player = ui.global::<Player>();
    let Some(art) = player.get_art().to_rgba8().filter(|_| player.get_has_art()) else { return false };
    let mut sums = [0_u64; 3];
    for pixel in art.as_slice() {
        sums[0] += u64::from(pixel.r);
        sums[1] += u64::from(pixel.g);
        sums[2] += u64::from(pixel.b);
    }
    assert_eq!((art.width(), art.height()), (512, 512));
    (0..3).all(|other| other == colour || sums[colour] > 2 * sums[other])
}

/// Waits for a recording and checks its pitch, and how loud it is compared to the first one.
fn chimed(home: &Arc<Helper>, first: &Rc<Cell<f64>>, what: &'static str, tone: Option<f64>, least: f64, most: f64) -> Step {
    let (home, first) = (home.clone(), first.clone());
    until(what, move |_| {
        let mut seen = home.seen.lock().unwrap();
        let Some(index) = seen.iter().position(|report| report["event"] == "recorded") else { return false };
        let report = seen.remove(index);
        let loudness = report["loudness"].as_f64().unwrap();
        if first.get() == 0. {
            assert!(loudness > 200., "{what}: {report}");
            first.set(loudness);
        }
        let share = loudness / first.get();
        println!("  {what}: {share:.2}");
        assert!((least..=most).contains(&share), "{what}: {share}");
        assert!(tone.is_none_or(|tone| (report["tone"].as_f64().unwrap() - tone).abs() <= 20.), "{what}: {report}");
        true
    })
}

fn main() {
    service::run_if_asked();
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let data = std::env::temp_dir().join(format!("rosebush-sendspin-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings::default();
    settings.voice.port = VOICE_PORT;
    settings.sendspin.port = PORT;
    settings.remote.port = REMOTE_PORT;
    // Stay out of sight of real servers on this network.
    (settings.voice.discoverable, settings.sendspin.discoverable) = (false, false);
    settings.voice.speaker = LOOPBACK.into();
    settings.voice.microphone = LOOPBACK.into();
    settings.save(&data.join("rosebush")).unwrap();
    Settings::default().save().unwrap();
    let service = service::Service::start();

    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();
    let home = Arc::new(Helper::start("voice_client.py", &[&VOICE_PORT.to_string(), &settings.voice.key]));
    let music = Arc::new(Helper::start("sendspin_server.py", &[&PORT.to_string()]));

    let send = |helper: &Arc<Helper>, line: &'static str| {
        let helper = helper.clone();
        act(move |_| helper.send(line))
    };
    let expect = |helper: &Arc<Helper>, what: &'static str, wanted: Value| {
        let helper = helper.clone();
        until(what, move |_| helper.take(&wanted))
    };
    // Waits for a recording and checks how loud the tone is, compared to the first one.
    let normal = Rc::new(Cell::new(0.));
    let heard = |what: &'static str, least: f64, most: f64| {
        let (home, normal) = (home.clone(), normal.clone());
        until(what, move |_| {
            let mut seen = home.seen.lock().unwrap();
            let Some(index) = seen.iter().position(|report| report["event"] == "recorded") else { return false };
            let report = seen.remove(index);
            let loudness = report["loudness"].as_f64().unwrap();
            if normal.get() == 0. {
                assert!(loudness > 200. && (report["tone"].as_f64().unwrap() - 330.).abs() <= 10., "the 330 Hz tone: {report}");
                normal.set(loudness);
            }
            let share = loudness / normal.get();
            println!("  {what}: {share:.2}");
            assert!((least..=most).contains(&share), "{what}: {share}");
            true
        })
    };
    let title = |wanted: &'static str| until(wanted, move |ui| ui.global::<Player>().get_title() == wanted);
    let idle = || until("idle", |ui| ui.global::<Voice>().get_phase() == "");

    let chime = Rc::new(Cell::new(0.));
    let password = settings.remote.password.as_str();
    let steps = vec![
        until("the service", |ui| ui.global::<Voice>().get_port() == i32::from(VOICE_PORT)),
        act(|ui| assert!(!ui.global::<Player>().get_available(), "nothing plays yet")),
        send(&home, "connect"),
        until("Home Assistant", |ui| ui.global::<Voice>().get_connected()),
        send(&music, "connect"),
        expect(&music, "the player", json!({"event": "connected", "name": "Rosebush", "mac": settings.voice.mac.to_lowercase(),
            "roles": ["artwork@v1", "color@v1", "controller@v1", "metadata@v1", "player@v1"]})),
        expect(&music, "its volume", json!({"event": "player", "volume": 70, "muted": false})),
        until("the server's name", |ui| ui.global::<Player>().get_server() == "Test Music"),
        // Music, on the screen, in Home Assistant and in the room.
        send(&music, "play First Song"),
        title("First Song"),
        act(|ui| tap(ui, 465., 45.)),
        until("playing", |ui| ui.global::<Player>().get_playing()),
        act(|ui| {
            let player = ui.global::<Player>();
            assert_eq!((player.get_artist().as_str(), player.get_length(), player.get_volume()), ("Test Band · Test Album", 200., 70.));
            assert!((29. ..35.).contains(&player.get_position()), "position: {}", player.get_position());
        }),
        cover("its cover", 0),
        expect(&home, "playing in Home Assistant", json!({"event": "media", "state": 2})),
        shot("sendspin-01-playing"),
        after(1000, |_| {}),
        send(&home, "record"),
        heard("normal", 1., 1.),
        // The assistant lowers the music and brings it back.
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        until("listening", |ui| ui.global::<Voice>().get_phase() == "listening"),
        after(1500, |_| {}),
        send(&home, "record"),
        heard("ducked", 0.05, 0.25),
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        idle(),
        after(1000, |_| {}),
        send(&home, "record"),
        heard("back again", 0.9, 1.1),
        // A notification lowers it too. This one comes from a phone, and is silent.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 226.)),
        to_the_end(),
        after(700, |ui| tap(ui, 700., 179.)),
        after(700, |ui| tap(ui, 700., 280.)),
        until("the upload page", |ui| ui.global::<Sounds>().get_upload_address() != ""),
        shot("sendspin-00-qr-code"),
        upload("silence.m4a", "anullsrc=r=44100:cl=stereo"),
        until("the page closes", |ui| ui.global::<Sounds>().get_upload_address() == "" && ui.global::<Sounds>().get_own_sound() == "silence.m4a"),
        send(&home, "record"),
        heard("ducked by a notification", 0.05, 0.25),
        act(|ui| ui.global::<Setup>().set_open(false)),
        after(2500, |_| {}),
        // The next track shows when its time has come, not before.
        send(&music, "schedule Second Song"),
        after(1200, |ui| assert_eq!((ui.global::<Player>().get_title().as_str(), shows_cover(ui, 0)), ("First Song", true), "too early")),
        title("Second Song"),
        cover("the next cover", 1),
        shot("sendspin-06-next-cover"),
        send(&music, "cover whole"),
        cover("a cover in one message", 2),
        send(&music, "cover none"),
        until("no cover", |ui| !ui.global::<Player>().get_has_art()),
        expect(&home, "the track in Home Assistant", json!({"event": "text", "key": 2, "text": "Second Song"})),
        expect(&home, "its artist", json!({"event": "text", "key": 3, "text": "Next Band"})),
        // Volume, from all sides.
        send(&music, "volume 30"),
        until("volume from the server", |ui| (ui.global::<Sounds>().get_media(), ui.global::<Sounds>().get_assistant()) == (30., 70.) && ui.global::<Player>().get_volume() == 30.),
        expect(&home, "volume in Home Assistant", json!({"event": "media", "volume": 0.3})),
        send(&home, "volume 0.6"),
        expect(&music, "volume from Home Assistant", json!({"event": "player", "volume": 60})),
        until("volume on the screen", |ui| ui.global::<Player>().get_volume() == 60.),
        send(&music, "mute on"),
        expect(&home, "muted in Home Assistant", json!({"event": "media", "muted": true})),
        send(&home, "record"),
        heard("muted", 0., 0.02),
        // On the screen: the media page's volume, which also ends the silence.
        act(|ui| tap(ui, 240., 480.)),
        expect(&music, "volume from the screen", json!({"event": "player", "volume": 25, "muted": false})),
        act(|_| assert_eq!((saved().voice.media_volume, saved().voice.volume, saved().notification_volume), (0.25, 0.7, 0.7), "each has its own volume")),
        // Buttons.
        act(|ui| tap(ui, 322., 342.)),
        expect(&music, "pause", json!({"event": "command", "command": "pause"})),
        send(&music, "pause"),
        until("paused", |ui| !ui.global::<Player>().get_playing() && ui.global::<Player>().get_title() == "Second Song"),
        expect(&home, "paused in Home Assistant", json!({"event": "media", "state": 3})),
        send(&home, "media PLAY"),
        expect(&music, "play from Home Assistant", json!({"event": "command", "command": "play"})),
        send(&music, "play Third Song"),
        title("Third Song"),
        expect(&home, "playing in Home Assistant", json!({"event": "media", "state": 2})),
        act(|ui| ui.global::<Player>().invoke_request_next()),
        expect(&music, "next", json!({"event": "command", "command": "next"})),
        // By voice. The late answer of Home Assistant changes nothing.
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        until("listening for next", |ui| ui.global::<Voice>().get_phase() == "listening"),
        expect(&home, "a request", json!({"event": "start"})),
        send(&home, "hear Next."),
        expect(&music, "next by voice", json!({"event": "command", "command": "next"})),
        expect(&home, "the request is cancelled", json!({"event": "stop", "aborted": true})),
        idle(),
        send(&home, "reply Too late"),
        after(600, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "", "no reply")),
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        until("listening for previous", |ui| ui.global::<Voice>().get_phase() == "listening"),
        expect(&home, "another request", json!({"event": "start"})),
        send(&home, "hear Jarvis, previous."),
        expect(&music, "previous by voice", json!({"event": "command", "command": "previous"})),
        idle(),
        send(&home, "end"),
        act(|ui| ui.global::<Player>().invoke_request_seek(90.)),
        expect(&music, "seek", json!({"event": "command", "command": "seek", "position": 90000})),
        // The remote control for Home Assistant's MPD integration.
        remote("wrong", &["status"], &["ACK [3@0] {password}", "ACK [4@0] {status}"]),
        remote(password, &["status", "currentsong"], &["state: play\n", "volume: 25\n", "duration: 200.000\n", "Title: Third Song\n", "Artist: Test Band\n", "Album: Test Album\n"]),
        remote(password, &["next", "previous", "seekcur 45", "random 1", "status"], &["random: 1\n"]),
        expect(&music, "next from the remote", json!({"event": "command", "command": "next"})),
        expect(&music, "previous from the remote", json!({"event": "command", "command": "previous"})),
        expect(&music, "seek from the remote", json!({"event": "command", "command": "seek", "position": 45000})),
        expect(&music, "shuffle from the remote", json!({"event": "command", "command": "shuffle", "on": true})),
        remote(password, &["repeat 1", "single 1", "status"], &["repeat: 1\n", "single: 1\n"]),
        remote(password, &["repeat 0", "single 0", "status"], &["repeat: 0\n", "single: 0\n"]),
        remote(password, &["setvol 35"], &[]),
        expect(&music, "volume from the remote", json!({"event": "player", "volume": 35})),
        // Settings.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 226.)),
        shot("sendspin-02-settings"),
        to_the_end(),
        after(700, |ui| tap(ui, 700., 520.)),
        shot("sendspin-03-settings-player"),
        act(|ui| {
            ui.global::<Player>().set_speaker_delay(120.);
            ui.global::<Player>().invoke_changed_setting();
        }),
        expect(&music, "delay", json!({"event": "delay", "delay": 120})),
        act(|_| assert_eq!(saved().sendspin.delay, 120)),
        shot("sendspin-04-settings-delay"),
        // Off and on again, by touch.
        act(|ui| tap(ui, 934., SWITCH)),
        expect(&music, "gone", json!({"event": "disconnected"})),
        until("nothing plays", |ui| !ui.global::<Player>().get_available() && !ui.global::<Player>().get_has_art()),
        expect(&home, "idle in Home Assistant", json!({"event": "media", "state": 1})),
        act(|_| assert!(!saved().sendspin.enabled)),
        shot("sendspin-05-settings-off"),
        act(|_| assert!(std::net::TcpStream::connect(("127.0.0.1", PORT)).is_err())),
        // Without music: the notification sound itself, and its own volume.
        act(|ui| ui.global::<Sounds>().invoke_upload(true)),
        until("the upload page again", |ui| ui.global::<Sounds>().get_upload_address() != ""),
        upload("tone.m4a", "sine=f=880:r=44100,volume=8"),
        until("the new sound", |ui| ui.global::<Sounds>().get_own_sound() == "tone.m4a"),
        send(&home, "record"),
        chimed(&home, &chime, "the uploaded sound", Some(880.), 1., 1.),
        after(2500, |ui| {
            ui.global::<Sounds>().set_notification(35.);
            ui.global::<Sounds>().invoke_changed_volume();
        }),
        send(&home, "record"),
        chimed(&home, &chime, "at half the volume", Some(880.), 0.4, 0.6),
        after(2500, |ui| ui.global::<Setup>().invoke_send_test()),
        send(&home, "record"),
        chimed(&home, &chime, "a notification", Some(880.), 0.4, 0.6),
        after(2500, |ui| {
            ui.global::<Alerts>().set_do_not_disturb(true);
            ui.global::<Alerts>().invoke_do_not_disturb_changed(true);
            ui.global::<Setup>().invoke_send_test();
        }),
        send(&home, "record"),
        chimed(&home, &chime, "do not disturb", None, 0., 0.01),
        // It is short, so the recording starts first.
        send(&home, "record 3"),
        after(1200, |ui| ui.global::<Sounds>().invoke_reset_sound()),
        chimed(&home, &chime, "the built-in sound", None, 0.005, 2.),
        act(|ui| tap(ui, 934., SWITCH)),
        until("on again", |_| std::net::TcpStream::connect(("127.0.0.1", PORT)).is_ok()),
        // The sound does not need the voice satellite.
        act(|ui| {
            ui.global::<Voice>().set_enabled(false);
            ui.global::<Voice>().invoke_changed_setting();
        }),
        expect(&home, "no satellite", json!({"event": "closed"})),
        send(&home, "record 3"),
        after(1200, |ui| ui.global::<Sounds>().invoke_reset_sound()),
        chimed(&home, &chime, "without the satellite", None, 0.005, 2.),
        act(|ui| ui.global::<Setup>().set_open(false)),
        after(1500, |_| {}),
    ];
    play(&ui, steps);
    let complaints: Vec<_> = music.seen.lock().unwrap().iter().filter(|report| report["event"] == "complaint").cloned().collect();
    assert!(complaints.is_empty(), "{complaints:?}");
    drop(app);
    drop(service);
    std::fs::remove_dir_all(data).unwrap();
}

/// Where the switch is in the Sendspin section.
const SWITCH: f32 = 186.;
