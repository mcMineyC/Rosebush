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
use rosebud::{Alerts, Player, Setup, Sounds, Voice, settings::Settings};
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

const VOICE_PORT: u16 = 16054;
const PORT: u16 = 18928;
const LOOPBACK: &str = "BlackHole 2ch";

fn saved() -> rosebush::settings::Settings {
    let file = rosebush_protocol::data_directory().join("daemon.json");
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

/// Sends three seconds of sound to the page behind the QR code, the way a phone does.
fn upload(name: &'static str, sound: &'static str) -> Step {
    act(move |ui| {
        let file = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
        let made = std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", sound, "-t", "3"]).arg(&file).status();
        assert!(made.unwrap().success());
        let address = format!("{}?name={name}", ui.global::<Sounds>().get_upload_address());
        let answer = reqwest::blocking::Client::new().post(address).body(std::fs::read(&file).unwrap()).send().unwrap();
        assert_eq!((answer.status().as_u16(), answer.text().unwrap().as_str()), (200, "Saved"));
        std::fs::remove_file(file).unwrap();
    })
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
    let mut settings = rosebush::settings::Settings { notification_port: 18126, ..Default::default() };
    settings.voice.port = VOICE_PORT;
    settings.sendspin.port = PORT;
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
    let steps = vec![
        until("the service", |ui| ui.global::<Voice>().get_port() == i32::from(VOICE_PORT)),
        act(|ui| assert!(!ui.global::<Player>().get_available(), "nothing plays yet")),
        send(&home, "connect"),
        until("Home Assistant", |ui| ui.global::<Voice>().get_connected()),
        send(&music, "connect"),
        expect(&music, "the player", json!({"event": "connected", "name": "Rosebush", "mac": settings.voice.mac.to_lowercase(),
            "roles": ["color@v1", "controller@v1", "metadata@v1", "player@v1"]})),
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
            assert!(player.get_tinted());
            assert_eq!(player.get_background(), slint::Color::from_rgb_u8(20, 60, 50));
        }),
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
        act(|ui| tap(ui, 196., 244.)),
        to_the_end(),
        after(700, |ui| tap(ui, 700., 179.)),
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
        after(1200, |ui| assert_eq!(ui.global::<Player>().get_title(), "First Song", "too early")),
        title("Second Song"),
        act(|ui| assert_eq!(ui.global::<Player>().get_background(), slint::Color::from_rgb_u8(70, 20, 60))),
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
        act(|ui| ui.global::<Player>().invoke_request_seek(90.)),
        expect(&music, "seek", json!({"event": "command", "command": "seek", "position": 90000})),
        // Settings.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 244.)),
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
        until("nothing plays", |ui| !ui.global::<Player>().get_available() && !ui.global::<Player>().get_tinted()),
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
    drop(app);
    drop(service);
    std::fs::remove_dir_all(data).unwrap();
}

/// Where the switch is in the Sendspin section.
const SWITCH: f32 = 186.;
