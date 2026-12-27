//! Drops the example app into the running system and uses it like a person would, on the display and from Home Assistant.
//! Needs macOS, the BlackHole 2ch loopback device and Python with aioesphomeapi:
//!   PYTHON=<python> cargo run --example apps_check -- <output folder>
//! Everything plays into BlackHole, so the room stays quiet and is not recorded.
#[path = "support/driver.rs"]
mod driver;
#[path = "support/helper.rs"]
mod helper;
#[path = "support/mock.rs"]
mod mock;
#[path = "support/service.rs"]
mod service;
use driver::{Step, act, after, down, mv, play, shot, tap, type_text, until, up};
use helper::Helper;
use rosebud::{Alerts, AppNode, Apps, MainWindow, Player, Setup, Sounds, Voice, settings::Settings};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const PORT: u16 = 16055;
const LOOPBACK: &str = "BlackHole 2ch";
const PLANT: &str = "dev.rosebush.plant";
const ALARM: &str = "dev.rosebush.alarm";
const FRAME: &str = "dev.rosebush.immich";
/// Where the open app starts, and where the first widget does before anything scrolls.
const PAGE: (f32, f32) = (76., 148.);

fn node(ui: &MainWindow, id: &str) -> AppNode {
    ui.global::<Apps>().get_screen().nodes.iter().find(|node| node.id == id).unwrap_or_else(|| panic!("the app shows no {id}"))
}

fn tap_node(ui: &MainWindow, id: &str) {
    let node = node(ui, id);
    tap(ui, PAGE.0 + node.x + node.width / 2., PAGE.1 + node.y + node.height / 2.);
}

fn shows(ui: &MainWindow, text: &str) -> bool {
    ui.global::<Apps>().get_screen().nodes.iter().any(|node| node.text.contains(text))
}

fn status(ui: &MainWindow, app: &str) -> String {
    ui.global::<Apps>().get_items().iter().find(|entry| entry.id == app).map(|entry| entry.status.into()).unwrap_or_default()
}

fn notified(ui: &MainWindow, text: &str) -> bool {
    ui.global::<Alerts>().get_items().iter().any(|item| item.title.contains(text) || item.message.contains(text))
}

/// Puts an app's zip into the drop folder of this check.
fn drop_app(folder: &'static str) -> Step {
    act(move |_| {
        let root = env!("CARGO_MANIFEST_DIR");
        let target = rosebush_protocol::apps::drop_folder(&rosebush_protocol::data_directory());
        assert!(Command::new("python3").arg(format!("{root}/scripts/pack_app.py")).arg(format!("{root}/{folder}")).arg(target).status().unwrap().success());
    })
}

/// How many programs of apps run in this data folder.
fn programs(data: &Path) -> usize {
    let installed = data.to_string_lossy().into_owned();
    // Their working folder is the app's.
    let open = Command::new("lsof").args(["-c", "/ython/", "-a", "-d", "cwd", "-Fn"]).output().unwrap();
    String::from_utf8_lossy(&open.stdout).lines().filter(|line| line.contains(installed.trim_start_matches("/private"))).count()
}

fn alarm_file() -> PathBuf {
    rosebush_protocol::data_directory().join("apps/data").join(ALARM).join("alarms.json")
}

/// What the alarm app has saved.
fn saved() -> Value {
    std::fs::read(alarm_file()).ok().and_then(|contents| serde_json::from_slice(&contents).ok()).unwrap_or_default()
}

fn alarms() -> Value {
    saved()["alarms"].clone()
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

/// Makes the first alarm due, and starts the app again to read it.
fn ring() -> Step {
    act(|ui| {
        ui.global::<Apps>().invoke_command(ALARM.into(), "stop".into());
        // It has its three seconds to end.
        std::thread::sleep(std::time::Duration::from_secs(1));
        let mut saved = saved();
        saved["alarms"][0]["snooze"] = json!(now());
        std::fs::write(alarm_file(), saved.to_string()).unwrap();
        ui.global::<Apps>().invoke_command(ALARM.into(), "start".into());
    })
}

/// A part of what the open app shows in Settings.
fn own_setting(ui: &MainWindow, which: impl Fn(&rosebud::AppNode) -> bool) -> rosebud::AppNode {
    ui.global::<Apps>().get_settings().nodes.iter().find(which).unwrap()
}

fn main() {
    service::run_if_asked();
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let data = std::env::temp_dir().join(format!("rosebush-apps-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings::default();
    settings.voice.port = PORT;
    settings.sendspin.enabled = false;
    settings.remote.enabled = false;
    // Stay out of sight of a real Home Assistant on this network.
    settings.voice.discoverable = false;
    settings.voice.wake_word = String::new();
    (settings.voice.microphone, settings.voice.speaker) = (LOOPBACK.into(), LOOPBACK.into());
    let home = mock::Mock::start(0);
    settings.save(&data.join("rosebush")).unwrap();
    Settings { home_assistant_url: home.url.clone(), home_assistant_token: mock::TOKEN.into(), return_after_minutes: 0, ..Default::default() }.save().unwrap();
    let service = service::Service::start();

    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();
    let client = Arc::new(Helper::start("entity_client.py", &[&PORT.to_string(), &settings.voice.key]));
    let send = |line: &'static str| {
        let client = client.clone();
        act(move |_| client.send(line))
    };
    let expect = |what: &'static str, wanted: Value| {
        let client = client.clone();
        until(what, move |_| client.take(&wanted))
    };
    let phase = |wanted: &'static str| until("a phase of the voice", move |ui| ui.global::<Voice>().get_phase() == wanted);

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
    let disk = data.join("disk");
    std::fs::create_dir(&disk).unwrap();
    let mut steps = vec![
        until("the service", |ui| ui.global::<Voice>().get_wake_words().row_count() > 1),
        act(|ui| tap(ui, 731., 45.)),
        act(|ui| assert_eq!(ui.get_page(), 4, "Apps tab")),
        shot("apps-01-empty"),
        // Installing. Nothing runs before someone agrees.
        drop_app("examples/apps/plant"),
        until("the app", |ui| status(ui, PLANT) == "needs-review"),
        until("a notification", |ui| notified(ui, "Plant is installed")),
        shot("apps-02-review-needed"),
        act(|ui| tap(ui, 147., 170.)),
        act(|ui| assert_eq!(ui.global::<Apps>().get_current().id, PLANT, "tap on the icon")),
        shot("apps-03-permissions"),
        act(|ui| ui.global::<Apps>().invoke_command(PLANT.into(), "allow".into())),
        until("the app runs", |ui| status(ui, PLANT) == "running"),
        until("its view", |ui| shows(ui, "Basil")),
        shot("apps-04-open"),
        // Its entities reach Home Assistant, which needs a new connection for them.
        expect("entities", json!({"event": "entities", "names": ["MediaPlayer Media player", "TextSensor Media title", "TextSensor Media artist", "TextSensor Media album", "Sensor Plant Moisture", "Switch Plant Pump", "Number Plant Target", "Select Plant Mode"]})),
        // Used on the display.
        act(|ui| tap_node(ui, "water")),
        until("the pump on the screen", |ui| node(ui, "water").on),
        expect("the pump in Home Assistant", json!({"event": "state", "entity": "dev_rosebush_plant_pump", "state": true})),
        act(|ui| tap_node(ui, "water")),
        expect("the pump in Home Assistant", json!({"event": "state", "entity": "dev_rosebush_plant_pump", "state": false})),
        act(|ui| {
            let mode = ui.global::<Apps>().get_screen().nodes.iter().find(|node| node.text == "Off").unwrap();
            tap(ui, PAGE.0 + mode.x + 20., PAGE.1 + mode.y + 20.);
        }),
        expect("the mode in Home Assistant", json!({"event": "state", "entity": "dev_rosebush_plant_mode", "state": "Off"})),
        act(|ui| {
            // Drag anywhere on the tile, by a quarter of its width.
            let tile = node(ui, "target");
            let (x, y) = (PAGE.0 + tile.x + 20., PAGE.1 + tile.y + 30.);
            down(ui, x, y);
            mv(ui, x + 20., y);
            mv(ui, x + tile.width / 4., y);
            up(ui, x + tile.width / 4., y);
        }),
        expect("the target in Home Assistant", json!({"event": "state", "entity": "dev_rosebush_plant_target", "state": 65.0})),
        // Used from another device.
        send("number dev_rosebush_plant_target 30"),
        until("the target on the screen", |ui| node(ui, "target").value == 30.),
        send("switch dev_rosebush_plant_pump on"),
        until("the pump on the screen", |ui| node(ui, "water").on),
        send("switch dev_rosebush_plant_pump off"),
        send("select dev_rosebush_plant_mode By itself"),
        until("the mode on the screen", |ui| ui.global::<Apps>().get_screen().nodes.iter().any(|node| node.text == "By itself" && node.on)),
        // Typing.
        act(|ui| ui.global::<rosebud::Keyboard>().set_enabled(true)),
        act(|ui| tap_node(ui, "name")),
        shot("apps-05-typing"),
        act(|ui| type_text(ui, " 2\n")),
        until("the new name", |ui| shows(ui, "Basil 2") && !ui.global::<Apps>().get_dialog().open),
        // Speaking and listening.
        act(|ui| tap_node(ui, "say")),
        phase("speaking"),
        phase(""),
        {
            let home = home.clone();
            act(move |_| assert!(home.take_calls().iter().any(|(name, data)| name == "tts" && data["engine_id"] == "tts.mock" && data["options"]["voice"] == "alba" && data["message"].as_str().unwrap().starts_with("Basil 2 is at"))))
        },
        act(|ui| tap_node(ui, "note")),
        phase("listening"),
        shot("apps-06-listening"),
        until("the question", |ui| ui.global::<Apps>().get_dialog().text == "Repot it in spring."),
        shot("apps-07-dialog"),
        act(|ui| ui.global::<Apps>().invoke_answer("Keep".into(), "".into())),
        until("the note", |ui| shows(ui, "Repot it in spring.")),
        // Cancelled on the screen. The loopback is silent, and the hint about that covers the button for a while.
        until("no hint", |ui| ui.global::<Voice>().get_note().is_empty()),
        act(|ui| tap_node(ui, "note")),
        phase("listening"),
        after(300, |ui| tap(ui, 960., 48.)),
        phase(""),
        // A sentence of the app's never gets further in Home Assistant than its recognition, and the app can answer at once.
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        phase("listening"),
        expect("a conversation", json!({"event": "start"})),
        send("hear Could you please water my basil 2?"),
        expect("the request is cancelled", json!({"event": "stop", "aborted": true})),
        send("end"),
        // The plant stops it by itself when the soil is wet, perhaps before anyone sees it on the screen.
        expect("the pump in Home Assistant", json!({"event": "state", "entity": "dev_rosebush_plant_pump", "state": true})),
        phase("speaking"),
        phase(""),
        {
            let home = home.clone();
            act(move |_| assert!(home.take_calls().iter().any(|(name, data)| name == "tts" && data["message"] == "Watering Basil 2.")))
        },
        send("switch dev_rosebush_plant_pump off"),
        until("the pump on the screen", |ui| !node(ui, "water").on),
        // Everything else is for Home Assistant.
        act(|ui| ui.global::<Voice>().invoke_tapped()),
        phase("listening"),
        expect("a conversation", json!({"event": "start"})),
        send("hear Water the lawn."),
        phase("thinking"),
        act(|ui| assert!(!node(ui, "water").on)),
        send("end"),
        phase(""),
        // The whole screen.
        act(|ui| tap(ui, 924., 116.)),
        until("room", |ui| ui.global::<Apps>().get_full_screen()),
        shot("apps-08-full-screen"),
        act(|ui| tap(ui, 992., 32.)),
        act(|ui| assert!(!ui.global::<Apps>().get_full_screen())),
        act(|ui| tap(ui, 100., 116.)),
        act(|ui| assert_eq!(ui.global::<Apps>().get_current().id, "", "the arrow leads back")),
        shot("apps-09-grid"),
        // An app that fills the screen and has no title bar, except for a moment.
        drop_app("examples/apps/immich"),
        until("the photo frame", |ui| status(ui, FRAME) == "needs-review"),
        act(|ui| ui.global::<Apps>().invoke_command(FRAME.into(), "allow".into())),
        until("the photo frame", |ui| status(ui, FRAME) == "running"),
        act(|ui| ui.global::<Apps>().invoke_open(FRAME.into())),
        act(|ui| assert!(ui.global::<Apps>().get_full_screen() && !ui.global::<Apps>().get_current().title_bar)),
        until("its view", |ui| ui.global::<Apps>().get_screen().embedded),
        // A window behind others draws nothing by itself. Then only pictures let the bar appear, and slide away.
        act(|ui| drop(ui.window().take_snapshot())),
        after(5000, |ui| drop(ui.window().take_snapshot())),
        shot("apps-09b-no-title-bar"),
        act(|ui| tap(ui, 992., 32.)),
        act(|ui| assert!(ui.global::<Apps>().get_full_screen(), "the bar is gone")),
        act(|ui| tap(ui, 500., 10.)),
        act(|ui| drop(ui.window().take_snapshot())),
        after(600, |ui| tap(ui, 992., 32.)),
        act(|ui| assert!(!ui.global::<Apps>().get_full_screen(), "the bar came back")),
        // The display returns to it by itself, as long as it runs.
        act(|ui| {
            let setup = ui.global::<Setup>();
            setup.set_return_to(format!("app:{FRAME}").into());
            setup.set_return_after(5);
            setup.invoke_changed_setting();
            ui.global::<Apps>().invoke_leave();
            ui.set_page(0);
        }),
        act(|ui| ui.set_idle_seconds(299)),
        until("the photo frame", |ui| ui.get_page() == 4 && ui.global::<Apps>().get_current().id == FRAME && ui.global::<Apps>().get_full_screen()),
        act(|ui| ui.global::<Apps>().invoke_command(FRAME.into(), "stop".into())),
        until("it stops, and nothing starts it again", |ui| status(ui, FRAME) == "stopped"),
        act(|ui| ui.set_idle_seconds(299)),
        until("the first page instead", |ui| ui.get_page() == 0),
        act(|ui| {
            let setup = ui.global::<Setup>();
            setup.set_return_to("for-you".into());
            setup.set_return_after(0);
            setup.invoke_changed_setting();
        }),
        act(|ui| ui.global::<Apps>().invoke_command(FRAME.into(), "uninstall".into())),
        until("it is gone", |ui| status(ui, FRAME).is_empty()),
        act(|ui| ui.set_page(4)),
        // Widgets, one of them from a Slint file.
        act(|ui| tap(ui, 149., 45.)),
        until("the widgets", |ui| {
            let widgets = ui.global::<Apps>().get_widgets();
            widgets.row_count() == 2 && widgets.iter().any(|widget| widget.content.embedded)
        }),
        shot("apps-10-widgets-peek"),
        act(|ui| {
            down(ui, 60., 500.);
            up(ui, 60., 500.);
            down(ui, 85., 510.);
            for y in [450., 350., 250., 150., 100.] {
                mv(ui, 85., y);
            }
            up(ui, 85., 100.);
        }),
        shot("apps-11-widgets"),
        act(|ui| {
            // The widgets are at the end of the page, 84 above its edge.
            let bottom = 92. + 508. - 84. - 16.;
            tap(ui, 76. + 164. + 28., bottom - 180. + 96. + 28.);
        }),
        expect("the pump from the Slint widget", json!({"event": "state", "entity": "dev_rosebush_plant_pump", "state": true})),
        shot("apps-12-watering"),
        act(|ui| {
            ui.global::<Setup>().set_dark(false);
            ui.global::<Setup>().set_seed("#78b6a2".into());
            ui.global::<Setup>().invoke_changed_setting();
        }),
        shot("apps-13-other-theme"),
        act(|ui| {
            ui.global::<Setup>().set_dark(true);
            ui.global::<Setup>().set_seed("".into());
            ui.global::<Setup>().invoke_changed_setting();
        }),
        // Settings.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 340.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_section(), 7)),
        shot("apps-14-settings"),
        act(|ui| tap(ui, 600., 188.)),
        shot("apps-15-info"),
        act(|ui| tap(ui, 410. + 481., 24. + 262.)),
        until("stopped", |ui| status(ui, PLANT) == "stopped" && ui.global::<Apps>().get_widgets().row_count() == 0),
        { let data = data.clone(); until("its program ends", move |_| programs(&data) == 0) },
        shot("apps-16-stopped"),
        act(|ui| tap(ui, 410. + 109., 24. + 262.)),
        until("open again", |ui| ui.get_page() == 4 && !ui.global::<Setup>().get_open() && status(ui, PLANT) == "running" && shows(ui, "Basil 2")),
        { let data = data.clone(); act(move |_| assert_eq!(programs(&data), 1, "one program")) },
        // The rest of what apps can do.
        drop_app("examples/support/probe"),
        until("the probe", |ui| status(ui, "probe") == "needs-review"),
        act(|ui| ui.global::<Apps>().invoke_command("probe".into(), "allow".into())),
        act(|ui| ui.global::<Apps>().invoke_open("probe".into())),
        until("its view", |ui| shows(ui, "limits")),
        act(|ui| tap_node(ui, "limits")),
        until("refusals", |ui| shows(ui, "call-service -")),
        shot("apps-17-refusals"),
        act(|ui| {
            for refusal in ["transcribe - The manifest does not ask", "set-entities - The manifest does not ask", "play - There is no file", "nonsense - ", "show - The manifest has no widget", "call-service - That is not"] {
                assert!(shows(ui, refusal), "{refusal}");
            }
        }),
        act(|ui| tap_node(ui, "home")),
        until("the lamp", |ui| shows(ui, "called") && shows(ui, "light.bed")),
        { let home = home.clone(); act(move |_| assert_eq!(home.take_calls().iter().filter(|(name, _)| name != "register").cloned().collect::<Vec<_>>(), [("light.turn_on".to_owned(), json!({"entity_id": "light.bed", "brightness_pct": 40}))])) },
        act(|ui| tap_node(ui, "sound")),
        until("now playing", |ui| ui.global::<Player>().get_title() == "Chime" && ui.global::<Player>().get_playing()),
        until("its cover", |ui| ui.global::<Player>().get_has_art() || !ui.global::<Player>().get_playing()),
        act(|ui| assert_eq!(ui.global::<Sounds>().get_media(), 35.)),
        until("the end of the sound", |ui| shows(ui, "sound stopped")),
        act(|ui| tap_node(ui, "track")),
        until("the app's own sound", |ui| ui.global::<Player>().get_title() == "Outside"),
        act(|ui| ui.global::<Player>().invoke_play_pause()),
        until("the button reaches the app", |ui| shows(ui, "command pause")),
        // A program that dies comes back.
        act(|ui| tap_node(ui, "crash")),
        until("it is gone", |ui| !shows(ui, "command pause")),
        until("it is back", |ui| shows(ui, "limits")),
        until("its music is gone", |ui| ui.global::<Player>().get_title() != "Outside"),
        // An app's own place in Settings, and the way that times are written.
        drop_app("examples/apps/alarm"),
        until("the alarm", |ui| status(ui, ALARM) == "needs-review"),
        act(|ui| ui.global::<Apps>().invoke_command(ALARM.into(), "allow".into())),
        act(|ui| ui.global::<Apps>().invoke_open(ALARM.into())),
        until("its view", |ui| ui.global::<Apps>().get_screen().embedded),
        shot("apps-20-no-alarms"),
        // The button below the list asks for a time. The middle of its clock is at 646, 270.
        act(|ui| tap(ui, 512., 148. + 436. - 56.)),
        until("the clock", |ui| ui.global::<Apps>().get_dialog().has_time),
        shot("apps-21-hour"),
        // 9, then 30 at the bottom of the face.
        act(|ui| tap(ui, 646. - 102., 270.)),
        shot("apps-22-minute"),
        act(|ui| tap(ui, 646., 270. + 102.)),
        act(|ui| tap(ui, 412., 330.)),
        shot("apps-23-afternoon"),
        act(|ui| tap(ui, 748., 446.)),
        until("the alarm", |_| alarms()[0]["hour"] == 21 && alarms()[0]["minute"] == 30),
        shot("apps-24-open-card"),
        // Its first day.
        act(|ui| tap(ui, 76. + 16. + 48., 148. + 16. + 60. + 112. + 28.)),
        until("the day", |_| alarms()[0]["days"] == json!([6])),
        act(|ui| tap(ui, 76. + 200., 148. + 40.)),
        until("the label", |ui| ui.global::<Apps>().get_dialog().has_field),
        act(|ui| ui.global::<Apps>().invoke_answer("OK".into(), "Work".into())),
        until("the label", |_| alarms()[0]["name"] == "Work"),
        // Closed again, and switched off.
        act(|ui| tap(ui, 76. + 872. - 52., 148. + 46.)),
        shot("apps-25-closed-card"),
        act(|ui| tap(ui, 76. + 872. - 16. - 50., 148. + 16. + 44. + 80.)),
        until("off", |_| alarms()[0]["on"] == false),
        shot("apps-26-off"),
        // The numbers can be typed.
        act(|ui| tap(ui, 160., 148. + 16. + 44. + 34.)),
        until("the clock", |ui| ui.global::<Apps>().get_dialog().has_time),
        act(|ui| ui.global::<rosebud::Keyboard>().set_enabled(true)),
        act(|ui| tap(ui, 262., 446.)),
        shot("apps-27-typing"),
        act(|ui| type_text(ui, "6\n45")),
        shot("apps-28-typed"),
        act(|ui| type_text(ui, "\n")),
        until("the time", |_| alarms()[0]["hour"] == 18 && alarms()[0]["minute"] == 45 && alarms()[0]["on"] == true),
        until("its settings", |ui| ui.global::<Apps>().get_items().iter().any(|entry| entry.id == ALARM && entry.has_settings)),
        act(|ui| ui.global::<Setup>().set_open(true)),
        act(|ui| tap(ui, 196., 104.)),
        act(|ui| type_text(ui, "alarm")),
        act(|ui| tap(ui, 196., 174.)),
        until("its page", |ui| ui.global::<Setup>().get_section() == 8 && ui.global::<Apps>().get_settings().nodes.row_count() > 0),
        // The keyboard covers the rest.
        act(|ui| ui.global::<rosebud::Keyboard>().set_enabled(false)),
        act(|ui| {
            let slider = own_setting(ui, |node| node.id == "snooze");
            tap(ui, 410. + slider.x + slider.width / 2., 24. + 80. + slider.y + slider.height / 2.);
        }),
        until("the choice", |ui| ui.global::<Apps>().get_settings().nodes.iter().any(|node| node.text.starts_with("Snooze for 1") && node.text != "Snooze for 1 minute")),
        act(|ui| tap(ui, 344., 104.)),
        shot("apps-29-own-settings"),
        act(|ui| {
            ui.global::<Setup>().set_use_24_hour(true);
            ui.global::<Setup>().set_monday_first(true);
            ui.global::<Setup>().invoke_changed_setting();
            ui.global::<Setup>().set_open(false);
            ui.global::<Setup>().set_section(7);
        }),
        after(1500, |_| {}),
        shot("apps-30-24-hour"),
        act(|ui| tap(ui, 160., 148. + 16. + 44. + 34.)),
        until("the clock", |ui| ui.global::<Apps>().get_dialog().has_time),
        shot("apps-30b-24-hour-face"),
        // 13 stands where 1 does, further inside.
        act(|ui| {
            let reach = 66.;
            tap(ui, 646. + reach * 30_f32.to_radians().sin(), 270. - reach * 30_f32.to_radians().cos());
        }),
        shot("apps-31-24-hour-minute"),
        act(|ui| tap(ui, 100., 300.)),
        act(|ui| assert!(!ui.global::<Apps>().get_dialog().open && alarms()[0]["hour"] == 18, "a tap beside it changes nothing")),
        act(|ui| tap(ui, 160., 148. + 16. + 44. + 34.)),
        until("the clock", |ui| ui.global::<Apps>().get_dialog().has_time),
        act(|ui| {
            let reach = 66.;
            tap(ui, 646. + reach * 30_f32.to_radians().sin(), 270. - reach * 30_f32.to_radians().cos());
        }),
        act(|ui| tap(ui, 748., 446.)),
        until("the time", |_| alarms()[0]["hour"] == 13 && alarms()[0]["minute"] == 45),
        // A sound of one's own, from the files that apps share.
        act(|_| {
            let shared = rosebush_protocol::apps::shared_folder(&rosebush_protocol::data_directory());
            std::fs::create_dir(shared.join("Songs")).unwrap();
            std::fs::write(shared.join("notes.txt"), "").unwrap();
            std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/voice/sounds/timer_finished.flac"), shared.join("Songs/Bells.flac")).unwrap();
        }),
        act(|ui| {
            ui.global::<Setup>().set_open(true);
            ui.global::<Setup>().set_section(8);
        }),
        until("its page", |ui| ui.global::<Apps>().get_settings().nodes.row_count() > 0),
        act(|ui| {
            let choose = own_setting(ui, |node| node.id == "choose-sound");
            tap(ui, 410. + choose.x + 20., 24. + 80. + choose.y + 20.);
        }),
        until("the files", |ui| ui.global::<Apps>().get_dialog().asks_file),
        act(|ui| assert_eq!(ui.global::<Apps>().get_files().iter().map(|file| file.name.to_string()).collect::<Vec<_>>(), ["Songs"])),
        shot("apps-32-files"),
        // The panel stands at 132, 24, and its list 180 below.
        act(|ui| tap(ui, 400., 24. + 180. + 28.)),
        until("the folder", |ui| ui.global::<Apps>().get_files().iter().any(|file| file.name == "Bells.flac")),
        shot("apps-33-folder"),
        act(|ui| tap(ui, 400., 24. + 180. + 28.)),
        until("the sound", |_| saved()["sound"] == "Bells.flac"),
        until("it plays", |ui| ui.global::<Player>().get_playing() && ui.global::<Player>().get_title() == "Bells.flac"),
        shot("apps-34-own-sound"),
        until("it stops", |ui| ui.global::<Player>().get_title() != "Bells.flac"),
        act(|ui| ui.global::<Setup>().set_open(false)),
        // It rings on the whole screen, whatever is open.
        ring(),
        until("it runs again", |ui| status(ui, ALARM) == "running"),
        act(|ui| ui.global::<Setup>().set_open(true)),
        until("the alert", |ui| ui.global::<Apps>().get_dialog().alert),
        until("its sound", |ui| ui.global::<Player>().get_playing() && ui.global::<Player>().get_title() == "Work"),
        shot("apps-35-ringing"),
        after(3000, |ui| assert!(ui.global::<Player>().get_title() == "Work" && ui.global::<Apps>().get_dialog().alert, "the short sound repeats")),
        act(|ui| tap(ui, 60., 300.)),
        act(|ui| assert!(ui.global::<Apps>().get_dialog().alert, "a tap beside the buttons does nothing")),
        act(|ui| tap(ui, 296., 480.)),
        until("snoozed", |ui| !ui.global::<Apps>().get_dialog().open && saved()["quiet"].is_null() && alarms()[0]["snooze"].as_f64().is_some_and(|until| until > now() + 300.)),
        until("silence", |ui| ui.global::<Player>().get_title() != "Work"),
        ring(),
        until("the alert", |ui| ui.global::<Apps>().get_dialog().alert),
        act(|ui| tap(ui, 728., 480.)),
        until("off", |ui| !ui.global::<Apps>().get_dialog().open && alarms()[0]["snooze"].is_null()),
        act(|ui| {
            ui.global::<Setup>().set_open(false);
            ui.global::<Setup>().set_section(7);
        }),
    ];
    // By voice. The app answers itself.
    steps.extend(command("hear Open the plant app."));
    steps.extend([until("the plant", |ui| ui.get_page() == 4 && ui.global::<Apps>().get_current().id == PLANT), phase("")]);
    steps.extend(command("hear Set an alarm for 6:45 in the morning, please."));
    steps.extend([
        phase("speaking"),
        until("the new alarm", |_| alarms()[1]["hour"] == 6 && alarms()[1]["minute"] == 45 && alarms()[1]["on"] == true),
        act(|ui| assert!(ui.global::<Voice>().get_reply().starts_with("Alarm set for 6:45, t"), "{}", ui.global::<Voice>().get_reply())),
        phase(""),
    ]);
    steps.extend(command("hear snooze the alarm"));
    steps.extend([until("an answer", |ui| ui.global::<Voice>().get_reply() == "No alarm is ringing."), phase("speaking"), phase("")]);
    steps.extend([ring(), until("the alert", |ui| ui.global::<Apps>().get_dialog().alert), until("its sound", |ui| ui.global::<Player>().get_playing())]);
    steps.extend(command("hear Snooze my alarm."));
    steps.extend([
        until("snoozed", |ui| !ui.global::<Apps>().get_dialog().open && saved()["quiet"].is_null() && alarms()[0]["snooze"].as_f64().is_some_and(|until| until > now() + 300.)),
        phase("speaking"),
        phase(""),
    ]);
    steps.extend([ring(), until("the alert", |ui| ui.global::<Apps>().get_dialog().alert), until("its sound", |ui| ui.global::<Player>().get_playing())]);
    steps.extend(command("hear Shut up."));
    steps.extend([
        until("off", |ui| !ui.global::<Apps>().get_dialog().open && alarms()[0]["snooze"].is_null() && ui.global::<Player>().get_title() != "Work"),
        after(500, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "", "nothing to say")),
    ]);
    steps.extend(vec![
        act(|ui| ui.global::<Apps>().invoke_command(ALARM.into(), "stop".into())),
        until("its settings go", |ui| !ui.global::<Apps>().get_items().iter().any(|entry| entry.has_settings)),
        act(|ui| ui.global::<Apps>().invoke_command(ALARM.into(), "uninstall".into())),
        until("uninstalled", |ui| status(ui, ALARM).is_empty()),
        // Bad files.
        act(|_| std::fs::write(rosebush_protocol::apps::drop_folder(&rosebush_protocol::data_directory()).join("bad.zip"), "not a zip").unwrap()),
        until("a refusal", |ui| notified(ui, "Could not install bad.zip")),
        // The view with the mistake says so, and hurts nobody else.
        act(|ui| ui.set_page(0)),
        until("the mistake", |ui| ui.global::<Apps>().get_widgets().iter().any(|widget| widget.content.message.contains("Nonsense"))),
        act(|ui| ui.global::<Setup>().set_open(true)),
        act(|ui| ui.global::<Apps>().set_details(PLANT.into())),
        act(|ui| tap(ui, 410. + 295., 24. + 262.)),
        until("the question", |ui| ui.global::<Apps>().get_dialog().title == "Uninstall Plant?"),
        shot("apps-18-uninstall"),
        act(|ui| ui.global::<Apps>().invoke_answer("Cancel".into(), "".into())),
        after(700, |ui| assert_eq!(status(ui, PLANT), "running", "only when asked to")),
        act(|ui| tap(ui, 410. + 295., 24. + 262.)),
        act(|ui| ui.global::<Apps>().invoke_answer("Uninstall".into(), "".into())),
        until("uninstalled", |ui| status(ui, PLANT).is_empty()),
        expect("its entities are gone", json!({"event": "entities", "names": ["MediaPlayer Media player", "TextSensor Media title", "TextSensor Media artist", "TextSensor Media album"]})),
        act(|_| {
            let apps = rosebush_protocol::data_directory().join("apps");
            assert!(!apps.join("installed").join(PLANT).exists() && !apps.join("data").join(PLANT).exists());
        }),
        shot("apps-19-uninstalled"),
        // All data moves to another folder, and everything starts again from there.
        act(|ui| ui.global::<Setup>().set_section(9)),
        shot("apps-36-storage"),
        act(|ui| tap(ui, 410. + 480., 24. + 126. + 96.)),
        until("the folders", |ui| ui.global::<Apps>().get_dialog().asks_folder),
        { let disk = disk.clone(); act(move |ui| ui.global::<Apps>().invoke_browse(disk.to_string_lossy().as_ref().into())) },
        shot("apps-37-choose-folder"),
        act(|ui| tap(ui, 132. + 760. - 80., 24. + 516.)),
        until("the question", |ui| ui.global::<Apps>().get_dialog().title == "Move all data?"),
        shot("apps-38-move"),
        act(|ui| ui.global::<Apps>().invoke_answer("Move".into(), "".into())),
        until("moved", |ui| ui.global::<Setup>().get_data_note() == "Everything has moved."),
        { let disk = disk.clone(); until("the probe again", move |ui| status(ui, "probe") == "running" && programs(&disk) == 1) },
        shot("apps-39-moved"),
        {
            let (data, disk) = (data.clone(), disk.clone());
            act(move |ui| {
                let (home, moved) = (data.join("rosebush"), disk.join("Rosebush"));
                assert_eq!(rosebush_protocol::data_directory(), moved.canonicalize().unwrap());
                assert!(["settings.json", "daemon.json", "apps/installed/probe", "files/Songs/Bells.flac"].iter().all(|name| moved.join(name).exists() && !home.join(name).exists()));
                assert_eq!(programs(&moved), 1, "from its new place");
                assert!(!ui.global::<Setup>().get_data_is_usual());
            })
        },
        // And back.
        act(|ui| ui.global::<Setup>().invoke_reset_data_folder()),
        act(|ui| ui.global::<Apps>().invoke_answer("Move".into(), "".into())),
        until("moved back", |ui| ui.global::<Setup>().get_data_is_usual()),
        { let data = data.clone(); until("the probe again", move |ui| status(ui, "probe") == "running" && programs(&data.join("rosebush")) == 1) },
        { let (data, disk) = (data.clone(), disk.clone()); act(move |_| assert!(data.join("rosebush/daemon.json").exists() && !disk.join("Rosebush").exists())) },
    ]);
    play(&ui, steps);
    drop(app);
    assert_eq!(programs(&data), 1, "the probe still runs");
    service.end();
    assert_eq!(programs(&data), 0, "no program outlives rosebush");
    drop(client);
    std::fs::remove_dir_all(data).unwrap();
}
