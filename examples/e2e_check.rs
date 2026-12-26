//! Runs the whole app against a stand-in Home Assistant: real touches, real
//! network calls, separate settings. Usage: cargo run --example e2e_check -- <output folder>
#[path = "support/driver.rs"]
mod driver;
#[path = "support/service.rs"]
mod service;
#[path = "support/mock.rs"]
mod mock;
use driver::{act, after, down, mv, pinch, play, shot, tap, type_text, until, up};
use mock::{Mock, TOKEN};
use rosebud::{Agenda, Alerts, Clock, Home, Keyboard, Planner, Player, Setup, Voice, settings::Settings};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

/// Whether the full-screen calendar shows this event.
fn planned(ui: &rosebud::MainWindow, title: &str) -> bool {
    let planner = ui.global::<Planner>();
    planner.get_days().iter().any(|day| day.events.iter().any(|event| event.title == title)) || planner.get_blocks().iter().any(|block| block.event.title == title)
}

fn has(ui: &rosebud::MainWindow, message: &str) -> bool {
    ui.global::<Alerts>().get_items().iter().any(|item| item.message == message)
}

fn drag(ui: &rosebud::MainWindow, from: (f32, f32), to: (f32, f32)) {
    down(ui, from.0, from.1);
    for step in 1..=5 {
        let part = step as f32 / 5.;
        mv(ui, from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part);
    }
    up(ui, to.0, to.1);
}

fn main() {
    service::run_if_asked();
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let data = std::env::temp_dir().join(format!("rosebush-e2e-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings::default();
    settings.remote.enabled = false;
    settings.voice.enabled = false;
    settings.sendspin.enabled = false;
    // Its sound would play in the room.
    settings.notification_volume = 0.;
    settings.save(&data.join("rosebush")).unwrap();
    let outdated: Arc<Mutex<Option<std::os::unix::net::UnixStream>>> = Arc::default();
    Settings { browser_mod_enabled: true, ..Default::default() }.save().unwrap();
    let service = Rc::new(RefCell::new(Some(service::Service::start())));

    let mock = Mock::start(0);
    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();
    // Gives each step its own handle on the mock.
    macro_rules! with {
        ($mock:ident, $step:expr) => {{
            let $mock = mock.clone();
            $step
        }};
    }
    // Waits for exactly these service calls.
    let calls = |wanted: Vec<(&'static str, serde_json::Value)>| {
        let (count, check) = (mock.clone(), mock.clone());
        let expected = wanted.len();
        [
            until("service call", move |_| count.call_count() >= expected),
            after(250, move |_| {
                let wanted: Vec<_> = wanted.iter().map(|(service, data)| ((*service).to_owned(), data.clone())).collect();
                assert_eq!(check.take_calls(), wanted);
            }),
        ]
    };

    let favourites = |ui: &rosebud::MainWindow| ui.global::<Home>().get_favourites().iter().map(|tile| tile.title.to_string()).collect::<Vec<_>>();
    let first_registration = Rc::new(RefCell::new(serde_json::Value::Null));
    let registered_first = first_registration.clone();
    let mut steps = vec![
        act(|ui| {
            assert_eq!(ui.global::<Home>().get_connection_note(), "Home Assistant is not set up");
            assert!(!ui.global::<Home>().get_light_available() && !ui.global::<Player>().get_available());
        }),
        shot("01-not-set-up"),
        // A wrong token must stop after one try, or Home Assistant may ban the display.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| assert!(ui.global::<Setup>().get_open(), "settings open")),
        act(|ui| tap(ui, 196., 397.)),
        act(|ui| tap(ui, 600., 172.)),
        with!(mock, act(move |ui| type_text(ui, &mock.url))),
        act(|ui| tap(ui, 600., 240.)),
        act(|ui| type_text(ui, "wrong")),
        with!(mock, act(move |ui| {
            assert_eq!(ui.global::<Setup>().get_url(), mock.url, "only ever connect to the stand-in");
            tap(ui, 902., 304.);
        })),
        until("refused token", |ui| ui.global::<Setup>().get_status() == "Home Assistant refused the access token"),
        shot("02-refused"),
        with!(mock, after(5500, move |_| assert_eq!(mock.logins.load(Ordering::Relaxed), 1, "no retry with a refused token"))),
        act(|ui| ui.global::<Setup>().set_token("".into())),
        // The keyboard on the screen: q, shift, a, s, 1, Backspace.
        act(|ui| ui.global::<Keyboard>().set_enabled(true)),
        act(|ui| tap(ui, 600., 240.)),
        shot("02b-keyboard"),
        act(|ui| [(56., 407.), (70., 513.), (104., 460.), (206., 460.), (56., 354.), (950., 513.)].iter().for_each(|&(x, y)| tap(ui, x, y))),
        act(|ui| assert_eq!(ui.global::<Setup>().get_token(), "qAs")),
        act(|ui| down(ui, 56., 407.)),
        shot("02c-keyboard-popup"),
        act(|ui| up(ui, 56., 407.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_token(), "qAsq")),
        // Without the number row, holding "w" types 2.
        act(|ui| ui.global::<Keyboard>().set_number_row(false)),
        act(|ui| down(ui, 158., 360.)),
        after(700, |ui| up(ui, 158., 360.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_token(), "qAsq2")),
        shot("02d-keyboard-no-numbers"),
        act(|ui| tap(ui, 42., 304.)),
        shot("02e-keyboard-hidden"),
        act(|ui| ui.global::<Setup>().set_section(6)),
        shot("02f-keyboard-settings"),
        act(|ui| {
            ui.global::<Setup>().set_section(0);
            ui.global::<Setup>().set_token("".into());
            ui.global::<Keyboard>().set_enabled(false);
        }),
        act(|ui| tap(ui, 600., 240.)),
        act(|ui| type_text(ui, TOKEN)),
        with!(mock, act(move |ui| {
            assert_eq!(ui.global::<Setup>().get_url(), mock.url, "only ever connect to the stand-in");
            tap(ui, 902., 304.);
        })),
        until("connected", |ui| ui.global::<Setup>().get_status() == "Connected"),
        act(|ui| assert_eq!(ui.global::<Setup>().get_dashboards().row_count(), 2)),
        with!(mock, act(move |ui| {
            let calls = mock.take_calls();
            assert_eq!((calls.len(), calls[0].0.as_str(), &calls[0].1["name"]), (1, "register", &json!("Rosebush")));
            assert_eq!(ui.global::<Setup>().get_notify_action(), "notify.mobile_app_rosebush");
            *registered_first.borrow_mut() = calls[0].1.clone();
        })),
        shot("03-connected"),
        act(|_| {
            let saved = Settings::load().unwrap();
            assert_eq!(saved.home_assistant_token, TOKEN, "settings are saved");
        }),
        act(|ui| tap(ui, 40., 39.)),
        until("live data", |ui| ui.global::<Agenda>().get_next_title() == "Swimming lesson"),
        act(|ui| {
            let (home, agenda, player) = (ui.global::<Home>(), ui.global::<Agenda>(), ui.global::<Player>());
            assert_eq!((home.get_light_name().as_str(), home.get_lights_level()), ("Bed", 50.));
            assert_eq!(home.get_target_temperature(), 68);
            assert_eq!(home.get_climate_status(), "Heating");
            assert_eq!(home.get_connection_note(), "");
            assert_eq!(agenda.get_weather(), "54° Partly cloudy");
            assert_ne!(agenda.get_alarm(), "");
            assert_eq!(player.get_title(), "First Song");
        }),
        until("album art", |ui| ui.global::<Player>().get_has_art()),
        shot("04-for-you"),
        // The "For you" section replaces the light and the thermostat while it is visible.
        act(|ui| assert_eq!(ui.global::<Home>().get_favourites().row_count(), 0)),
        with!(mock, act(move |_| mock.change("input_boolean.favourites", |state| state["state"] = "on".into()))),
        until("the first two visible cards", move |ui| favourites(ui) == ["Strip", "Desk chargers"]),
        shot("04a-favourites"),
        act(|ui| tap(ui, 836., 200.)),
    ];
    steps.extend(calls(vec![("switch.toggle", json!({"entity_id": ["switch.chargers"]}))]));
    steps.push(act(|ui| tap(ui, 600., 200.)));
    steps.extend(calls(vec![("light.turn_off", json!({"entity_id": ["light.strip"]}))]));
    steps.extend([
        act(|ui| tap(ui, 600., 200.)),
        act(|ui| tap(ui, 836., 200.)),
    ]);
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.strip"]})), ("switch.toggle", json!({"entity_id": ["switch.chargers"]}))]));
    steps.extend([
        with!(mock, act(move |_| mock.change("input_boolean.away", |state| state["state"] = "off".into()))),
        until("other cards", move |ui| favourites(ui) == ["Grill light", "Strip"]),
        with!(mock, act(move |_| {
            mock.change("input_boolean.away", |state| state["state"] = "on".into());
            mock.change("input_boolean.favourites", |state| state["state"] = "off".into());
        })),
        until("the light and the thermostat again", move |ui| favourites(ui).is_empty()),
        act(|ui| tap(ui, 836., 430.)),
    ]);
    steps.extend(calls(vec![("script.turn_on", json!({"entity_id": ["script.good_morning"]}))]));
    let routines = |ui: &rosebud::MainWindow| ui.global::<Home>().get_routines().iter().map(|routine| routine.title.to_string()).collect::<Vec<_>>();
    steps.extend([
        until("the last run", |ui| ui.global::<Home>().get_routines().row_data(0).unwrap().status.starts_with("Ran ")),
        act(move |ui| assert_eq!(routines(ui), ["Good morning"], "only what its conditions allow")),
        // Conditions follow the home.
        with!(mock, act(move |_| mock.change("input_boolean.away", |state| state["state"] = "off".into()))),
        until("another routine", move |ui| routines(ui) == ["Good morning", "Leaving"]),
        shot("04b-two-routines"),
        act(|ui| tap(ui, 760., 476.)),
        with!(mock, after(400, move |ui| {
            assert_eq!(mock.take_calls(), [], "asks first");
            tap(ui, 760., 476.);
        })),
    ]);
    steps.extend(calls(vec![("script.turn_on", json!({"entity_id": "script.leaving"}))]));
    steps.extend([
        with!(mock, act(move |_| mock.change("input_boolean.routines", |state| state["state"] = "off".into()))),
        until("no routines", move |ui| routines(ui).is_empty()),
        shot("04c-no-routines"),
        act(|ui| tap(ui, 625., 45.)),
        act(|ui| assert_eq!(ui.get_page(), 3)),
        shot("05-home-control"),
        act(|ui| tap(ui, 180., 200.)),
        act(|ui| assert!(!ui.global::<Home>().get_lights_on(), "the tap shows at once")),
    ]);
    steps.extend(calls(vec![("light.turn_off", json!({"entity_id": ["light.bed"]}))]));
    steps.push(act(|ui| tap(ui, 180., 200.)));
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"]}))]));
    // Drag right by a quarter of the card. Only the final level goes out.
    steps.push(act(|ui| {
        down(ui, 150., 200.);
        mv(ui, 170., 200.);
        mv(ui, 256., 200.);
        up(ui, 256., 200.);
    }));
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"], "brightness_pct": 75}))]));
    steps.extend([
        act(|ui| assert_eq!(ui.global::<Home>().get_lights_level(), 75.)),
        // An update from elsewhere must not break a drag in progress.
        act(|ui| {
            down(ui, 150., 200.);
            mv(ui, 170., 200.);
        }),
        with!(mock, act(move |_| mock.change("light.bed", |state| state["attributes"]["brightness"] = json!(26)))),
        after(400, |ui| {
            mv(ui, 107.6, 200.);
            up(ui, 107.6, 200.);
        }),
    ]);
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"], "brightness_pct": 65}))]));
    // Hold for the light controls, then pick the second of the presets that Home Assistant has for this light.
    steps.push(act(|ui| down(ui, 180., 200.)));
    steps.push(after(800, |ui| up(ui, 180., 200.)));
    steps.push(act(|ui| {
        let home = ui.global::<Home>();
        assert!(home.get_show_light_controls());
        assert_eq!((home.get_popup_name().as_str(), home.get_popup_colour(), home.get_popup_level()), ("Bed", 0, 65.));
    }));
    steps.push(act(|ui| tap(ui, 576., 216.)));
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"], "rgb_color": [255, 80, 130]}))]));
    steps.push(act(|ui| assert_eq!(ui.global::<Home>().get_popup_colour(), 1)));
    steps.push(shot("06-light-controls"));
    // A new preset: the light shows the colour at once, and saving keeps what else the registry has.
    steps.push(act(|ui| tap(ui, 704., 216.)));
    steps.push(act(|ui| {
        assert!(ui.global::<Home>().get_popup_picking() && ui.global::<Home>().get_popup_has_pick(), "starts with the light's colour");
        tap(ui, 609., 308.);
    }));
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"], "hs_color": [90.0, 75.0]}))]));
    steps.push(shot("06b-new-preset"));
    steps.push(act(|ui| tap(ui, 826., 476.)));
    steps.extend(calls(vec![("registry.update", json!({"entity_id": "light.bed", "options_domain": "light", "options": {
        "other": true, "favorite_colors": [{"color_temp_kelvin": 2700}, {"rgb_color": [255, 80, 130]}, {"hs_color": [90.0, 75.0]}],
    }}))]));
    steps.push(until("the new preset", |ui| ui.global::<Home>().get_popup_presets().row_count() == 3 && ui.global::<Home>().get_popup_colour() == 2));
    steps.push(shot("06c-saved-preset"));
    // A change in Home Assistant's own app shows up too.
    steps.push(with!(mock, act(move |_| mock.save_presets("light.bed", json!({"favorite_colors": [{"color_temp_kelvin": 2700}]})))));
    steps.push(until("presets from elsewhere", |ui| ui.global::<Home>().get_popup_presets().row_count() == 1));
    // Without the right to change the registry it says so.
    steps.push(act(|ui| tap(ui, 576., 216.)));
    steps.push(act(|ui| tap(ui, 776., 308.)));
    steps.extend(calls(vec![("light.turn_on", json!({"entity_id": ["light.bed"], "color_temp_kelvin": 4350}))]));
    steps.push(with!(mock, act(move |_| mock.refuse_services(true))));
    steps.push(act(|ui| tap(ui, 826., 476.)));
    steps.push(until("refusal", |ui| ui.global::<Alerts>().get_banner_title() == "The preset was not saved"));
    steps.push(act(|ui| {
        assert_eq!(ui.global::<Home>().get_popup_presets().row_count(), 1);
        assert_eq!(ui.global::<Alerts>().get_banner_text(), "Only an administrator's access token can save presets.");
        ui.global::<Alerts>().set_banner_title("".into());
    }));
    steps.push(with!(mock, act(move |_| mock.refuse_services(false))));
    // A light that Home Assistant has no entry for gets the usual presets and no way to save.
    steps.push(act(|ui| ui.global::<Home>().invoke_open_light("light.strip".into(), "Strip".into(), true, 50.)));
    steps.push(act(|ui| assert_eq!((ui.global::<Home>().get_popup_presets().row_count(), ui.global::<Home>().get_popup_can_save()), (8, false))));
    steps.push(act(|ui| tap(ui, 896., 92.)));
    // Three quick taps make one request.
    steps.push(act(|ui| {
        tap(ui, 892., 298.);
        tap(ui, 892., 298.);
        tap(ui, 892., 298.);
    }));
    steps.push(act(|ui| assert_eq!(ui.global::<Home>().get_target_temperature(), 71)));
    steps.extend(calls(vec![("climate.set_temperature", json!({"entity_id": ["climate.hall"], "temperature": 71}))]));
    // Scroll down the dashboard. The drag starts on a tile and must not press it.
    steps.push(act(|ui| down(ui, 640., 420.)));
    for y in [400., 340., 280., 220., 160., 100.] {
        steps.push(after(20, move |ui| mv(ui, 640., y)));
    }
    steps.push(after(300, |ui| up(ui, 640., 100.)));
    steps.push(shot("07-dashboard"));
    steps.extend([
        with!(mock, act(move |_| assert_eq!(mock.take_calls(), [], "scrolling presses nothing"))),
        act(|ui| {
            let tiles: Vec<_> = ui.global::<Home>().get_tiles().iter().map(|tile| (tile.title.to_string(), tile.status.to_string())).collect();
            assert_eq!(tiles.len(), 11);
            let glyph = |title: &str| ui.global::<Home>().get_tiles().iter().find(|tile| tile.title == title).unwrap().glyph;
            assert_eq!((glyph("Grill light").as_str(), glyph("Server").as_str(), glyph("Bed").as_str()), ("\u{f06a6}", "\u{f0c54}", "\u{e0f0}"));
            assert_eq!(ui.global::<Home>().get_badges().iter().map(|badge| badge.text.to_string()).collect::<Vec<_>>(), ["412 W", "Desk chargers · On"]);
            let calendar = ui.global::<Home>().get_tiles().iter().find(|tile| tile.kind == "calendar").unwrap();
            let events: Vec<_> = calendar.days.iter().map(|day| day.events.row_count()).collect();
            assert_eq!(events, [1, 1, 0, 0, 0, 0, 0]);
            assert!(tiles.contains(&("Power".into(), "412 W".into())) && tiles.contains(&("Server".into(), "On".into())), "{tiles:?}");
        }),
        // A change elsewhere in the home shows up by itself.
        with!(mock, act(move |_| mock.change("sensor.power", |state| state["state"] = "99".into()))),
        until("live sensor", |ui| ui.global::<Home>().get_tiles().iter().any(|tile| tile.status == "99 W")),
        // A refused request puts the old state back and says so.
        act(|ui| tap(ui, 465., 45.)),
        with!(mock, act(move |_| mock.refuse_services(true))),
        act(|ui| tap(ui, 322., 342.)),
        until("failure banner", |ui| ui.global::<Alerts>().get_banner_title() == "That did not work"),
        act(|ui| assert!(ui.global::<Player>().get_playing(), "still playing")),
        shot("08-failed-request"),
        with!(mock, act(move |_| mock.refuse_services(false))),
        act(|ui| tap(ui, 322., 342.)),
    ]);
    steps.extend(calls(vec![("media_player.media_pause", json!({"entity_id": ["media_player.den"]}))]));
    steps.push(act(|ui| tap(ui, 414., 342.)));
    steps.extend(calls(vec![("media_player.media_next_track", json!({"entity_id": ["media_player.den"]}))]));
    steps.push(until("next song", |ui| ui.global::<Player>().get_title() == "Second Song"));
    steps.push(act(|ui| tap(ui, 240., 480.)));
    steps.extend(calls(vec![("media_player.volume_set", json!({"entity_id": ["media_player.den"], "volume_level": 0.25}))]));
    steps.push(act(|ui| tap(ui, 322., 248.)));
    steps.extend(calls(vec![("media_player.media_seek", json!({"entity_id": ["media_player.den"], "seek_position": 120.0}))]));
    steps.push(shot("09-media"));
    let crashing = service.clone();
    steps.extend([
        // The failure banner may still cover the tabs.
        act(|ui| ui.global::<Alerts>().set_banner_title("".into())),
        act(|ui| tap(ui, 310., 45.)),
        shot("10-today"),
        // Up next opens the full-screen calendar.
        act(|ui| tap(ui, 700., 200.)),
        act(|ui| assert!(ui.global::<Planner>().get_open(), "up next opens the calendar")),
        until("this month", |ui| planned(ui, "Bin day") && ui.global::<Planner>().get_note() == ""),
        act(|ui| assert_eq!((ui.global::<Planner>().get_period(), ui.global::<Planner>().get_shows_today()), (0, true))),
        shot("10b-calendar-month"),
        act(|ui| tap(ui, 688., 44.)),
        act(|ui| assert!(!ui.global::<Planner>().get_shows_today(), "next month")),
        until("events of next month", |ui| planned(ui, "Holiday")),
        shot("10c-calendar-next-month"),
        // A crowded day: overlapping events stand side by side, and all of them are counted.
        act(|ui| {
            let planner = ui.global::<Planner>();
            let day = planner.get_days().iter().position(|day| day.number == "15").unwrap();
            assert_eq!(planner.get_days().row_data(day).unwrap().count, 5);
            // The grid of days: 7 columns from (24, 112), as many rows as weeks down to 584.
            let (column, week, weeks) = (day % 7, day / 7, planner.get_days().row_count() / 7);
            tap(ui, 24. + 140. * (column as f32 + 0.5), 112. + 476. / weeks as f32 * (week as f32 + 0.5));
        }),
        act(|ui| {
            let planner = ui.global::<Planner>();
            let day = planner.get_days().row_data(0).unwrap();
            assert_eq!((planner.get_period(), day.number.as_str(), day.count), (2, "15", 5), "a tap on a day shows it");
            assert_eq!(planner.get_blocks().iter().map(|block| (block.lane, block.lanes)).collect::<Vec<_>>(), [(0, 2), (1, 2), (1, 2), (0, 1)]);
        }),
        shot("10c-calendar-crowded-day"),
        act(|ui| tap(ui, 866., 44.)),
        shot("10c-calendar-crowded-week"),
        // A month of five rows shows three events a day, and they have to fit.
        act(|ui| {
            let planner = ui.global::<Planner>();
            planner.invoke_period_chosen(0);
            planner.invoke_stepped(1);
            while planner.get_days().row_count() != 35 {
                planner.invoke_stepped(1);
            }
        }),
        until("a full day", |ui| planned(ui, "Football")),
        act(|ui| assert!(ui.global::<Planner>().get_days().iter().any(|day| day.number == "10" && day.events.row_count() == 3 && day.more == 0))),
        shot("10c-calendar-full-day"),
        // Events that are over are muted, but the lines of the hours must not show through.
        act(|ui| {
            let planner = ui.global::<Planner>();
            planner.invoke_today_chosen();
            planner.invoke_period_chosen(2);
            planner.invoke_stepped(-1);
        }),
        until("yesterday", |ui| planned(ui, "Dentist")),
        act(|ui| assert!(ui.global::<Planner>().get_blocks().iter().any(|block| block.event.title == "Dentist" && block.event.over))),
        shot("10c-calendar-yesterday"),
        // Two fingers zoom, and 10 AM stays between them.
        act(|ui| pinch(ui, 600., (188., 288.), (138., 338.))),
        act(|ui| {
            let hour = ui.global::<Planner>().get_hour_height();
            assert!((100. ..=125.).contains(&hour), "twice as far apart, about twice the height: {hour}");
        }),
        shot("10c-calendar-zoomed-in"),
        act(|ui| pinch(ui, 600., (100., 580.), (330., 350.))),
        act(|ui| assert_eq!(ui.global::<Planner>().get_hour_height(), 0., "the whole day fits")),
        shot("10c-calendar-zoomed-out"),
        // The same for a week, on a crowded one.
        act(|ui| {
            let planner = ui.global::<Planner>();
            planner.invoke_today_chosen();
            planner.invoke_period_chosen(0);
            planner.invoke_stepped(1);
            let day = planner.get_days().iter().position(|day| day.number == "15").unwrap();
            planner.invoke_day_chosen(day as i32);
        }),
        until("a crowded day", |ui| planned(ui, "Theatre")),
        shot("10c-calendar-crowded-day-zoomed-out"),
        act(|ui| ui.global::<Planner>().invoke_period_chosen(1)),
        act(|ui| pinch(ui, 600., (190., 570.), (370., 390.))),
        shot("10c-calendar-week-zoomed-out"),
        // Back to the usual height for the steps that follow.
        act(|ui| ui.global::<Planner>().set_hour_height(60.)),
        act(|ui| tap(ui, 538., 44.)),
        act(|ui| assert!(ui.global::<Planner>().get_shows_today(), "back to today")),
        act(|ui| tap(ui, 866., 44.)),
        act(|ui| {
            let planner = ui.global::<Planner>();
            assert_eq!((planner.get_period(), planner.get_days().row_count(), planner.get_hours().row_count()), (1, 7, 24));
        }),
        shot("10d-calendar-week"),
        // Today's heading leads to today, and the arrow to tomorrow.
        act(|ui| tap(ui, 24. + 64. + 130.3 * (ui.global::<Planner>().get_now_column() as f32 + 0.5), 130.)),
        act(|ui| {
            let planner = ui.global::<Planner>();
            assert_eq!((planner.get_period(), planner.get_shows_today(), planner.get_all_day_rows()), (2, true, 1));
        }),
        act(|ui| tap(ui, 688., 44.)),
        until("tomorrow", |ui| planned(ui, "Swimming lesson")),
        act(|ui| {
            let planner = ui.global::<Planner>();
            let block = planner.get_blocks().row_data(0).unwrap();
            assert_eq!((planner.get_days().row_data(0).unwrap().title.as_str(), block.event.title.as_str(), block.start, block.length), ("Tomorrow", "Swimming lesson", 16 * 60, 45));
            assert_eq!(planner.get_days().row_data(0).unwrap().count, 1);
        }),
        shot("10e-calendar-day"),
        act(|ui| tap(ui, 52., 44.)),
        act(|ui| assert!(!ui.global::<Planner>().get_open() && ui.get_page() == 1, "back on Today")),
        // Notifications from Home Assistant through the phone app channel and Browser Mod.
        after(6000, |ui| assert_eq!(ui.global::<Alerts>().get_banner_title(), "", "the banner goes away")),
        with!(mock, act(move |_| {
            mock.push(json!({"message": "command_screen_on"}));
            mock.push(json!({"title": "Front door", "message": "Motion near the entry", "data": {"tag": "door"}}));
        })),
        until("banner", |ui| ui.global::<Alerts>().get_banner_title() == "Front door"),
        shot("11-banner"),
        with!(mock, act(move |_| mock.browser_mod("Hello from Browser Mod"))),
        until("Browser Mod", |ui| ui.global::<Alerts>().get_banner_text() == "Hello from Browser Mod"),
        act(|ui| assert!(ui.global::<Alerts>().get_unread() >= 2)),
        // A short swipe brings the banner back, a longer one hides it but keeps the notification.
        act(|ui| drag(ui, (400., 50.), (460., 50.))),
        after(300, |ui| assert_ne!(ui.global::<Alerts>().get_banner_title(), "")),
        act(|ui| drag(ui, (400., 60.), (400., 10.))),
        until("banner swiped away", |ui| ui.global::<Alerts>().get_banner_title() == ""),
        act(|ui| assert!(!ui.global::<Alerts>().get_panel_open() && has(ui, "Hello from Browser Mod"))),
        // The same tag replaces, and the sender can take it back.
        with!(mock, act(move |_| mock.push(json!({"title": "Front door", "message": "All quiet", "data": {"tag": "door"}})))),
        until("replaced", |ui| has(ui, "All quiet") && !has(ui, "Motion near the entry")),
        with!(mock, act(move |_| {
            mock.push(json!({"title": "Oven", "message": "Hot", "data": {"tag": "oven"}}));
            mock.push(json!({"message": "clear_notification", "data": {"tag": "oven"}}));
            mock.push(json!({"message": "Washer done"}));
        })),
        until("untitled", |ui| has(ui, "Washer done")),
        act(|ui| assert!(!has(ui, "Hot") && !has(ui, "clear_notification") && !has(ui, "command_screen_on"))),
        act(|ui| ui.global::<Alerts>().set_banner_title("".into())),
        act(|ui| tap(ui, 852., 46.)),
        act(|ui| assert_eq!(ui.global::<Alerts>().get_unread(), 0, "opening marks as read")),
        shot("12-notifications"),
        // Swiping the second row dismisses only that one. A little sideways does not.
        act(|ui| drag(ui, (700., 300.), (640., 300.))),
        after(400, |ui| assert!(has(ui, "Washer done") && has(ui, "All quiet") && has(ui, "Hello from Browser Mod"))),
        act(|ui| {
            down(ui, 600., 300.);
            mv(ui, 640., 300.);
            mv(ui, 720., 302.);
        }),
        shot("12b-swiping"),
        act(|ui| up(ui, 760., 302.)),
        until("swiped away", |ui| !has(ui, "All quiet")),
        act(|ui| assert!(has(ui, "Washer done") && has(ui, "Hello from Browser Mod"))),
        shot("12c-swiped"),
        // A slower drag up scrolls the list and dismisses nothing.
        act(|ui| down(ui, 700., 460.)),
        after(150, |ui| mv(ui, 700., 440.)),
        after(30, |ui| mv(ui, 700., 400.)),
        after(30, |ui| mv(ui, 700., 340.)),
        after(200, |ui| up(ui, 700., 340.)),
        act(|ui| assert!(has(ui, "Washer done") && has(ui, "Hello from Browser Mod"))),
        shot("12d-scrolled"),
        // Do not disturb keeps the history but shows no banner.
        act(|ui| tap(ui, 946., 128.)),
        act(|ui| assert!(ui.global::<Alerts>().get_do_not_disturb())),
        with!(mock, act(move |_| mock.push(json!({"title": "Quiet", "message": "No banner"})))),
        until("quiet notification", |ui| ui.global::<Alerts>().get_items().iter().any(|item| item.title == "Quiet")),
        act(|ui| assert_eq!(ui.global::<Alerts>().get_banner_title(), "")),
        act(|ui| tap(ui, 100., 300.)),
        act(|ui| assert!(!ui.global::<Alerts>().get_panel_open())),
        // Losing Home Assistant and getting it back, with a change in between.
        with!(mock, act(move |_| {
            mock.accept(false);
            mock.forget_app();
        })),
        until("offline", |ui| ui.global::<Home>().get_connection_note() == "Home Assistant is offline"),
        act(|ui| tap(ui, 625., 45.)),
        act(|ui| tap(ui, 824., 298.)),
        until("offline banner", |ui| ui.global::<Alerts>().get_banner_title() == "Home Assistant is not connected"),
        act(|ui| assert_eq!(ui.global::<Home>().get_target_temperature(), 71, "offline taps change nothing")),
        shot("13-offline"),
        with!(mock, act(move |_| {
            mock.change("climate.hall", |state| state["attributes"]["temperature"] = json!(60));
            mock.accept(true);
        })),
        until("reconnected", |ui| ui.global::<Home>().get_connection_note() == "" && ui.global::<Home>().get_target_temperature() == 60),
        // The service crashes and comes back. The display stays up and connects again.
        act(move |_| drop(crashing.take())),
        act(|ui| ui.global::<Voice>().set_enabled(true)),
        // Only the first page has the talk button.
        shot("13a-no-talk-button"),
        act(|ui| ui.set_page(0)),
        after(500, |ui| tap(ui, 512., 560.)),
        until("no service", |ui| ui.global::<Alerts>().get_banner_title() == "Sound and voice are not running"),
        act(|ui| ui.set_page(3)),
        shot("13b-no-service"),
        // A service of another version answers. The display says so until the right one is back.
        {
            let outdated = outdated.clone();
            act(move |ui| {
                ui.global::<Alerts>().set_banner_title("".into());
                let socket = rosebush_protocol::socket_path(&rosebush_protocol::data_directory());
                let _ = std::fs::remove_file(&socket);
                let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
                let outdated = outdated.clone();
                std::thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    let choices = rosebush_protocol::VoiceChoices { enabled: true, ..Default::default() };
                    let settings = rosebush_protocol::ServiceSettings { version: rosebush_protocol::VERSION - 1, choices, ..Default::default() };
                    stream.write_all(rosebush_protocol::to_line(&rosebush_protocol::Event::Settings(settings)).as_bytes()).unwrap();
                    *outdated.lock().unwrap() = Some(stream);
                });
            })
        },
        until("another version", |ui| ui.global::<Alerts>().get_banner_title() == "Rosebush does not match this display"),
        shot("13c-another-version"),
        after(7000, |ui| assert_ne!(ui.global::<Alerts>().get_banner_title(), "", "it stays")),
        act(move |_| {
            // Both ends have to close, or the new service thinks that another one runs.
            drop(outdated.lock().unwrap().take());
            *service.borrow_mut() = Some(service::Service::start());
        }),
        until("the right version", |ui| ui.global::<Alerts>().get_banner_title() == ""),
        until("connected again", |ui| !ui.global::<Voice>().get_enabled()),
        // It was forgotten meanwhile, so it registered again as the same device.
        with!(mock, act(move |_| {
            let registered: Vec<_> = mock.take_calls().into_iter().filter(|(name, _)| name == "register").collect();
            assert_eq!(registered.len(), 1);
            assert_eq!(registered[0].1["device_id"], first_registration.borrow()["device_id"]);
            mock.push(json!({"title": "Back", "message": "Again"}));
        })),
        until("notifications again", |ui| ui.global::<Alerts>().get_items().iter().any(|item| item.title == "Back")),
        // Display settings.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 174.)),
        act(|ui| tap(ui, 934., 379.)),
        act(|ui| tap(ui, 760., 472.)),
        act(|ui| {
            let saved = Settings::load().unwrap();
            assert_eq!((saved.use_24_hour_mode, saved.theme_seed.as_str(), saved.do_not_disturb), (true, "#d8a85e", true));
            assert_eq!(ui.global::<Clock>().get_time().len(), 5);
        }),
        // The last row lies below the edge. The drag starts on a row and must not press it.
        act(|ui| down(ui, 640., 480.)),
        after(30, |ui| mv(ui, 640., 440.)),
        after(30, |ui| mv(ui, 640., 380.)),
        after(30, |ui| mv(ui, 640., 300.)),
        after(30, |ui| mv(ui, 640., 200.)),
        after(200, |ui| up(ui, 640., 200.)),
        after(800, |ui| tap(ui, 934., 326.)),
        act(|ui| tap(ui, 874., 419.)),
        act(|_| {
            let saved = Settings::load().unwrap();
            assert_eq!((saved.week_starts_on_monday, saved.return_after_minutes), (true, 5));
        }),
        shot("14-display-settings"),
        // A touch or a key starts the count again. Without one, everything closes and the first page returns.
        act(|ui| ui.set_idle_seconds(290)),
        act(|ui| tap(ui, 600., 60.)),
        act(|ui| assert!(ui.get_idle_seconds() < 5, "a touch counts")),
        act(|ui| {
            ui.set_idle_seconds(290);
            // The same place again.
            tap(ui, 600., 60.);
        }),
        act(|ui| assert!(ui.get_idle_seconds() < 5, "so does another in the same place")),
        act(|ui| {
            ui.set_page(3);
            ui.global::<Planner>().invoke_opened();
            ui.global::<Planner>().set_open(true);
            ui.global::<Setup>().set_return_after(0);
            ui.set_idle_seconds(299);
        }),
        after(2500, |ui| assert_eq!(ui.get_page(), 3, "never")),
        act(|ui| ui.global::<Setup>().set_return_after(5)),
        act(|ui| ui.set_idle_seconds(298)),
        until("the first page", |ui| ui.get_page() == 0),
        act(|ui| assert!(!ui.global::<Setup>().get_open() && !ui.global::<Planner>().get_open(), "nothing covers it")),
        act(|ui| ui.global::<Setup>().set_open(true)),
        // Another category and back starts at the top again.
        act(|ui| tap(ui, 196., 226.)),
        act(|ui| tap(ui, 196., 174.)),
        act(|ui| {
            let planner = ui.global::<Planner>();
            planner.invoke_opened();
            planner.invoke_period_chosen(0);
            assert_eq!(planner.get_days().row_data(0).unwrap().weekday, "Mon");
            planner.invoke_closed();
        }),
        act(|ui| tap(ui, 934., 286.)),
        act(|ui| tap(ui, 196., 454.)),
        shot("15-notification-settings-light"),
        act(|ui| tap(ui, 196., 492.)),
        shot("16-logs"),
        act(|ui| assert!(ui.global::<Setup>().get_logs().row_count() > 3)),
        // Another dashboard replaces the cards.
        act(|ui| tap(ui, 196., 397.)),
        act(|ui| tap(ui, 840., 364.)),
        until("other dashboard", |ui| ui.global::<Home>().get_tiles().row_count() == 1),
        act(|ui| tap(ui, 40., 39.)),
        shot("17-light-theme"),
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| tap(ui, 196., 174.)),
        act(|ui| tap(ui, 850., 193.)),
        shot("18-dimmed"),
        after(1200, |_| assert!(Settings::load().unwrap().device_brightness < 90.)),
    ]);
    play(&ui, steps);
    drop(app);

    use std::os::unix::fs::PermissionsExt;
    for file in ["settings.json", "daemon.json", "companion.json"] {
        let mode = std::fs::metadata(data.join("rosebush").join(file)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only the owner can read the tokens in {file}");
    }
    std::fs::remove_dir_all(data).unwrap();
}
