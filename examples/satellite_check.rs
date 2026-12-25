//! Checks that the display tells a stand-in Home Assistant about its new address, once, and only if it was added before.
//! Also chooses an assistant.
#[path = "support/driver.rs"]
#[allow(dead_code)]
mod driver;
#[path = "support/mock.rs"]
#[allow(dead_code)]
mod mock;
#[path = "support/service.rs"]
mod service;

use driver::{act, after, play, shot, tap, to_the_end, until};
use rosebud::{Setup, Voice, settings::Settings};
use serde_json::json;
use slint::{ComponentHandle, Model};

const PORT: u16 = 16054;

fn main() {
    service::run_if_asked();
    // With this argument the display was never added, and must not add itself.
    let never_added = std::env::args().any(|argument| argument == "never-added");
    let data = std::env::temp_dir().join(format!("rosebush-address-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings::default();
    settings.voice.port = PORT;
    // The one that the stand-in knows.
    settings.voice.mac = "02:00:00:00:00:0A".into();
    settings.voice.discoverable = false;
    settings.voice.microphone = "Unplugged".into();
    settings.voice.speaker = "Unplugged".into();
    settings.sendspin.enabled = false;
    settings.remote.enabled = false;
    settings.save(&data.join("rosebush")).unwrap();
    let home = mock::Mock::start(0);
    let old = if never_added { "" } else { "192.0.2.1" };
    Settings { home_assistant_url: home.url.clone(), home_assistant_token: mock::TOKEN.into(), voice_address: old.into(), ..Default::default() }.save().unwrap();
    let service = service::Service::start();
    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();

    let (chosen, elsewhere) = (home.clone(), home.clone());
    let folder = std::env::args().skip(1).find(|argument| argument != "never-added").unwrap_or_else(|| std::env::temp_dir().display().to_string());
    let folder = std::path::PathBuf::from(folder);
    let flows = move || home.take_calls().into_iter().filter(|(name, _)| name.starts_with("flow")).collect::<Vec<_>>();
    let again = flows.clone();
    let key = settings.voice.key.clone();
    let steps = if never_added {
        vec![after(25_000, move |_| assert!(flows().is_empty(), "added without being asked"))]
    } else {
        vec![
            until("assistants", |ui| ui.global::<Voice>().get_assistants().row_count() == 3 && ui.global::<Voice>().get_assistant() == "preferred"),
            act(|ui| {
                ui.global::<Setup>().set_section(3);
                ui.global::<Setup>().set_open(true);
            }),
            to_the_end(),
            shot(&folder, "satellite-1-assistants"),
            // The second of the two columns, in the first row.
            after(600, |ui| tap(ui, 410. + 20. + 16. + 261. + 127., 472.)),
            until("the choice", |ui| ui.global::<Voice>().get_assistant() == "Local"),
            after(500, move |_| {
                let calls: Vec<_> = chosen.take_calls().into_iter().filter(|(name, _)| name.starts_with("select")).collect();
                assert_eq!(calls, [("select.select_option".to_owned(), json!({"entity_id": ["select.wall_assistant"], "option": "Local"}))]);
            }),
            shot(&folder, "satellite-2-chosen"),
            // Someone chooses another one in Home Assistant.
            act(move |_| elsewhere.change("select.wall_assistant", |state| state["state"] = json!("preferred"))),
            until("the choice from elsewhere", |ui| ui.global::<Voice>().get_assistant() == "preferred"),
            // Only the close button stops a conversation. The service has none, so a request to stop would bring its own state.
            act(|ui| {
                ui.global::<Setup>().set_open(false);
                ui.global::<Voice>().set_phase("thinking".into());
            }),
            after(300, |ui| tap(ui, 512., 240.)),
            after(300, |ui| tap(ui, 512., 520.)),
            shot(&folder, "satellite-3-thinking"),
            after(500, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "thinking", "a tap must not close it")),
            act(|ui| ui.global::<Voice>().set_phase("speaking".into())),
            after(300, |ui| tap(ui, 512., 240.)),
            after(500, |ui| assert_eq!(ui.global::<Voice>().get_phase(), "speaking", "a tap must not close it")),
            act(|ui| tap(ui, 960., 48.)),
            until("closed", |ui| ui.global::<Voice>().get_phase() == ""),
            after(17_000, |_| {}),
            until("the new address", |_| Settings::load().unwrap().voice_address == "127.0.0.1"),
            act(move |_| {
                let wanted = [("flow", json!({"handler": "esphome", "show_advanced_options": false})), ("flow/f1", json!({"host": "127.0.0.1", "port": PORT})), ("flow/f1", json!({"noise_psk": key}))];
                assert_eq!(flows(), wanted.map(|(name, data)| (name.to_owned(), data)));
            }),
            after(20_000, move |_| assert!(again().is_empty(), "told twice")),
        ]
    };
    play(&ui, steps);
    drop(app);
    drop(service);
    std::fs::remove_dir_all(data).unwrap();
}
