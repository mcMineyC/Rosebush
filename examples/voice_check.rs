//! Checks the voice satellite with Home Assistant's own ESPHome library and real sound devices.
//! Needs macOS, ffmpeg, the BlackHole 2ch loopback device and Python with aioesphomeapi:
//!   PYTHON=<python> cargo run --example voice_check -- <output folder>
//! Everything plays into BlackHole, so the room stays quiet and is not recorded.
#[path = "support/driver.rs"]
mod driver;
#[path = "support/helper.rs"]
mod helper;
#[path = "support/service.rs"]
mod service;
#[path = "support/mock.rs"]
mod mock;
use driver::{Step, act, after, play, shot, tap, to_the_end, until};
use helper::Helper;
use rosebud::{Planner, Setup, Voice, settings::Settings};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::process::Command;
use std::sync::Arc;

const PORT: u16 = 16053;
const LOOPBACK: &str = "BlackHole 2ch";
const TALK: (f32, f32) = (512., 560.);
const CLOSE: (f32, f32) = (960., 48.);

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
    tap(ui, 700., 24. + 126. + 24. + 56. * (index + 1) as f32);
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
    let mut settings = rosebush::settings::Settings::default();
    settings.voice.port = PORT;
    settings.sendspin.enabled = false;
    settings.remote.enabled = false;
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
    let client = Arc::new(Helper::start("voice_client.py", &[&PORT.to_string(), &settings.voice.key]));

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

    // Says something that never gets further in Home Assistant than its recognition.
    let command = |line: &'static str| -> Vec<Step> {
        vec![
            act(|ui| ui.global::<Voice>().invoke_tapped()),
            phase("listening"),
            expect("a conversation", json!({"event": "start"})),
            send(line),
            expect("the request is cancelled", json!({"event": "stop", "aborted": true})),
            send("end"),
        ]
    };
    let calls = |what: &'static str, name: &'static str, data: Value| {
        let home = home.clone();
        until(what, move |_| home.take_calls().contains(&(name.into(), data.clone())))
    };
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
        expect("device", json!({"event": "device", "friendly": "Rosebush", "mac": mac, "features": 61, "entities": ["MediaPlayerInfo", "TextSensorInfo", "TextSensorInfo", "TextSensorInfo"]})),
        expect("wake words", json!({"event": "wake-words", "active": ["okay_nabu"]})),
        until("connected", |ui| ui.global::<Voice>().get_connected()),
        shot("voice-02-ready"),
        // Choose the sound devices.
        until("missing microphone", |ui| ui.global::<Voice>().get_note() == "There is no microphone called Unplugged"),
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 226.)),
        to_the_end(),
        shot("voice-11-sound"),
        after(600, |ui| tap(ui, 700., 370.)),
        until("microphones", |ui| ui.global::<Voice>().get_microphones().row_count() > 0),
        shot("voice-12-microphones"),
        act(|ui| choose(ui, &ui.global::<Voice>().get_microphones())),
        to_the_end(),
        after(600, |ui| tap(ui, 700., 445.)),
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
        after(500, |ui| tap(ui, CLOSE.0, CLOSE.1)),
        expect("stopped", json!({"event": "stop", "aborted": true})),
        idle(),
        send("reply Too late"),
        after(600, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "", "a stopped run stays stopped")),
        // A tap on the microphone, or anywhere else, asks for the answer now.
        talk(),
        expect("tap", json!({"event": "start", "phrase": null})),
        phase("listening"),
        // Listening shows on the screen while the sound before it still plays.
        after(1500, |ui| tap(ui, 512., 240.)),
        expect("the end of the recording", json!({"event": "stop", "aborted": false})),
        phase("thinking"),
        send("hear that is all"),
        until("what was said", |ui| ui.global::<Voice>().get_heard() == "that is all"),
        send("reply Right away."),
        phase("speaking"),
        expect("the reply ends", json!({"event": "finished", "success": true})),
        idle(),
        // Skipping goes to the player in Home Assistant when nothing plays here.
        talk(),
        expect("tap", json!({"event": "start", "phrase": null})),
        phase("listening"),
        {
            let home = home.clone();
            act(move |_| drop(home.take_calls()))
        },
        send("hear Next song."),
        expect("the request is cancelled", json!({"event": "stop", "aborted": true})),
        {
            let home = home.clone();
            until("the next track in Home Assistant", move |_| home.take_calls().contains(&("media_player.media_next_track".into(), json!({"entity_id": ["media_player.den"]}))))
        },
        idle(),
        send("end"),
    ];
    // Rosebush's own commands. Screens first.
    for (line, page) in [("hear Open the media player.", 2), ("hear open home control screen", 3), ("hear open today", 1), ("hear open the apps page", 4), ("hear open for you", 0)] {
        steps.extend(command(line));
        steps.extend([until("the page", move |ui| ui.get_page() == page), idle()]);
    }
    steps.extend(command("hear Open the week calendar view."));
    steps.extend([until("the week", |ui| ui.global::<Planner>().get_open() && ui.global::<Planner>().get_period() == 1), idle(), shot("voice-14-week")]);
    steps.extend(command("hear open settings"));
    steps.extend([until("settings instead", |ui| ui.global::<Setup>().get_open() && !ui.global::<Planner>().get_open()), idle()]);
    steps.extend(command("hear open for you"));
    steps.extend([until("the first page", |ui| !ui.global::<Setup>().get_open() && ui.get_page() == 0), idle()]);
    // The player in Home Assistant.
    steps.extend(command("hear Turn shuffle on."));
    steps.push(calls("shuffle", "media_player.shuffle_set", json!({"entity_id": ["media_player.den"], "shuffle": true})));
    steps.extend(command("hear turn loop on"));
    steps.push(calls("repeat", "media_player.repeat_set", json!({"entity_id": ["media_player.den"], "repeat": "all"})));
    steps.extend(command("hear pause the music"));
    steps.push(calls("pause", "media_player.media_pause", json!({"entity_id": ["media_player.den"]})));
    steps.extend(command("hear play"));
    steps.push(calls("play", "media_player.media_play", json!({"entity_id": ["media_player.den"]})));
    // A timer. The wake word gets through while it rings.
    steps.extend(command("hear Set a timer for four seconds."));
    steps.extend([
        phase("speaking"),
        act(|ui| assert_eq!(ui.global::<Voice>().get_reply(), "Timer set for 4 seconds.")),
        phase("ringing"),
        act(|ui| assert_eq!(ui.global::<Voice>().get_reply(), "Your timer for 4 seconds is done")),
        after(500, |_| speak("Okay Nabu.")),
        expect("the wake word", json!({"event": "start", "phrase": "Okay Nabu"})),
        phase("listening"),
        send("misheard"),
        phase("ringing"),
        act(|ui| assert_eq!(ui.global::<Voice>().get_reply(), "Your timer for 4 seconds is done", "it rings on")),
        after(1500, |_| speak("Okay Nabu.")),
        expect("the wake word", json!({"event": "start", "phrase": "Okay Nabu"})),
        send("hear Stop the timer."),
        expect("the request is cancelled", json!({"event": "stop", "aborted": true})),
        idle(),
        send("end"),
        after(1000, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "", "it does not ring again")),
    ]);
    // One that still runs is dropped. Without any, Home Assistant is asked.
    steps.extend(command("hear set a countdown for an hour and a half"));
    steps.extend([phase("speaking"), idle()]);
    steps.extend(command("hear stop my timer"));
    steps.extend([until("which one", |ui| ui.global::<Voice>().get_reply() == "Stopped the timer for 1 hour and 30 minutes."), idle()]);
    steps.extend([
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        phase("listening"),
        expect("a conversation", json!({"event": "start"})),
        send("hear stop my timer"),
        phase("thinking"),
        send("end"),
        idle(),
    ]);
    // Silence after the answer. A timer is loud all the same.
    steps.extend(command("hear Shut up!"));
    steps.extend([phase("speaking"), idle(), expect("muted", json!({"event": "media", "muted": true}))]);
    steps.extend(command("hear set a timer for 1 second"));
    steps.extend([phase("ringing"), send("record 2"), {
        let client = client.clone();
        until("the timer is heard", move |_| client.seen.lock().unwrap().iter().any(|report| report["event"] == "recorded" && report["loudness"].as_i64() > Some(200)))
    }]);
    steps.extend([act(|ui| ui.global::<Voice>().invoke_tapped()), idle(), send("announce Quiet"), phase("speaking"), send("record"), {
        let client = client.clone();
        until("an announcement is not", move |_| client.seen.lock().unwrap().iter().any(|report| report["event"] == "recorded" && report["loudness"] == 0))
    }, idle()]);
    // The sound comes back before the request is cancelled.
    steps.extend([
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        phase("listening"),
        expect("a conversation", json!({"event": "start"})),
        send("hear volume up"),
        expect("not muted", json!({"event": "media", "muted": false})),
        expect("the request is cancelled", json!({"event": "stop", "aborted": true})),
        send("end"),
        idle(),
    ]);
    steps.extend(vec![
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
            assert_eq!((saved.wake_word.as_str(), saved.media_volume), ("hey_jarvis", 0.4));
        }),
        send("media UNMUTE"),
        after(1500, |_| speak("Hey Jarvis.")),
        expect("the new wake word", json!({"event": "start", "phrase": "Hey Jarvis"})),
        send("hear nothing"),
        send("end"),
        idle(),
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 283.)),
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
    ]);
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
    drop(client);
    std::fs::remove_dir_all(data).unwrap();
}

