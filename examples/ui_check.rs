//! Drives the real UI with touch input, checks the results and saves pictures.
//! Usage: cargo run --example ui_check -- <output folder>
#[path = "support/driver.rs"]
mod driver;
use driver::{act, after, down, mv, play, shot, tap, to_the_end, type_text, up};
use rosebud::{Alerts, Home, Planner, Player, Routine, Setup, Sounds};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

fn main() {
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let ui = rosebud::create().unwrap();
    let runs = Rc::new(RefCell::new(Vec::new()));
    let list = runs.clone();
    ui.global::<Home>().on_request_routine(move |index| list.borrow_mut().push(index));
    let steps = vec![
        shot("1-for-you"),
        act(|ui| tap(ui, 900., 278.)),
        act(|ui| assert_eq!(ui.global::<Home>().get_target_temperature(), 22, "raise temperature")),
        act(|ui| tap(ui, 832., 278.)),
        act(|ui| assert_eq!(ui.global::<Home>().get_target_temperature(), 21, "lower temperature")),
        act(|ui| tap(ui, 836., 430.)),
        { let ran = runs.clone(); act(move |_| assert_eq!(ran.take(), [0], "routine runs")) },
        // Two share the card. The one that wants a confirmation needs a second tap.
        act(|ui| show_routines(ui, &[("Good night", false), ("Leaving", true)])),
        act(|ui| tap(ui, 760., 476.)),
        shot("1b-two-routines"),
        { let ran = runs.clone(); act(move |ui| { assert!(ran.take().is_empty(), "asks first"); tap(ui, 760., 476.); }) },
        { let ran = runs.clone(); act(move |_| assert_eq!(ran.take(), [1], "second tap runs it")) },
        act(|ui| show_routines(ui, &[("Good night", false), ("Leaving", false), ("Movie night", false), ("Reading", false)])),
        shot("1c-four-routines"),
        act(|ui| show_routines(ui, &[])),
        act(|ui| tap(ui, 836., 430.)),
        { let ran = runs.clone(); act(move |ui| { assert!(ran.take().is_empty()); assert!(ui.global::<Planner>().get_open(), "without routines, the next event has their place"); }) },
        act(|ui| tap(ui, 52., 44.)),
        act(|ui| assert!(!ui.global::<Planner>().get_open() && ui.get_page() == 0, "closing the calendar leads back")),
        act(|ui| tap(ui, 300., 200.)),
        act(|ui| { assert_eq!(ui.get_page(), 1, "the clock leads to Today"); ui.set_page(0); }),
        shot("1d-no-routines"),
        act(|ui| tap(ui, 625., 45.)),
        act(|ui| assert_eq!(ui.get_page(), 3, "tap on the scaled Home control tab")),
        shot("2-home-control"),
        // Tap switches the light off.
        act(|ui| tap(ui, 180., 200.)),
        act(|ui| assert!(!ui.global::<Home>().get_lights_on(), "tap turns light off")),
        // Sample tiles keep their state, so put the light back by hand. `e2e_check` taps it on again.
        act(|ui| ui.global::<Home>().set_lights_on(true)),
        // Drag right by a quarter of the card: +25%.
        act(|ui| { down(ui, 150., 200.); mv(ui, 170., 200.); mv(ui, 256., 200.); up(ui, 256., 200.); }),
        act(|ui| {
            let h = ui.global::<Home>();
            assert_eq!(h.get_lights_level(), 75., "drag sets level");
            assert!(h.get_lights_on(), "drag must not toggle");
        }),
        shot("4-home-control-changed"),
        // Hold opens the light controls without toggling.
        act(|ui| down(ui, 180., 200.)),
        after(800, |ui| up(ui, 180., 200.)),
        act(|ui| {
            let h = ui.global::<Home>();
            assert!(h.get_show_light_controls(), "hold opens controls");
            assert!(h.get_lights_on(), "hold must not toggle");
        }),
        shot("5-light-controls"),
        // The second row starts with the fifth preset; the place after the last one adds another.
        act(|ui| tap(ui, 448., 304.)),
        act(|ui| assert_eq!(ui.global::<Home>().get_popup_colour(), 4, "preset")),
        act(|ui| tap(ui, 448., 392.)),
        act(|ui| assert!(ui.global::<Home>().get_popup_picking(), "new preset")),
        shot("5a-new-preset"),
        act(|ui| tap(ui, 688., 476.)),
        act(|ui| assert!(!ui.global::<Home>().get_popup_picking(), "cancel")),
        act(|ui| tap(ui, 251., 238.)),
        act(|ui| assert!((ui.global::<Home>().get_lights_level() - 75.).abs() <= 1., "tall slider: {}", ui.global::<Home>().get_lights_level())),
        act(|ui| tap(ui, 896., 92.)),
        act(|ui| assert!(!ui.global::<Home>().get_show_light_controls(), "close button")),
        // Scroll to the calendar at the very end and pick Thursday.
        drag_up(),
        drag_up(),
        shot("5b-calendar"),
        act(|ui| tap(ui, 646., 164.)),
        shot("5c-calendar-thursday"),
        act(|ui| tap(ui, 465., 45.)),
        act(|ui| assert_eq!(ui.get_page(), 2, "Media tab")),
        shot("6-media"),
        act(|ui| tap(ui, 322., 342.)),
        act(|ui| assert!(!ui.global::<Player>().get_playing(), "pause")),
        act(|ui| tap(ui, 240., 480.)),
        act(|ui| assert!((ui.global::<Player>().get_volume() - 25.).abs() <= 1., "volume: {}", ui.global::<Player>().get_volume())),
        shot("7-media-paused"),
        act(|ui| tap(ui, 310., 45.)),
        shot("8-today"),
        // Settings.
        act(|ui| tap(ui, 920., 46.)),
        act(|ui| assert!(ui.global::<Setup>().get_open(), "gear opens settings")),
        act(|ui| assert_eq!(ui.global::<Home>().get_screen_brightness(), 50., "opening settings changes nothing")),
        act(|ui| tap(ui, 940., 193.)),
        act(|ui| assert!(ui.global::<Home>().get_screen_brightness() > 88., "brightness: {}", ui.global::<Home>().get_screen_brightness())),
        act(|ui| { down(ui, 940., 193.); mv(ui, 800., 193.); mv(ui, 600., 193.); up(ui, 600., 193.); }),
        act(|ui| assert_eq!(ui.global::<Home>().get_screen_brightness(), 5., "settings never go fully dark")),
        act(|ui| tap(ui, 850., 193.)),
        act(|ui| assert!((ui.global::<Home>().get_screen_brightness() - 50.).abs() <= 1.)),
        shot("9-settings-display"),
        act(|ui| { down(ui, 196., 520.); for y in [500., 450., 400., 300., 200.] { mv(ui, 196., y); } up(ui, 196., 200.); }),
        after(1500, |ui| assert_eq!(ui.global::<Setup>().get_section(), 1, "a drag chooses nothing")),
        shot("9b-scrolled"),
        act(|ui| tap(ui, 196., 513.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_section(), 6, "keyboard, after scrolling")),
        act(|ui| tap(ui, 196., 570.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_section(), 9, "storage, after scrolling")),
        act(|ui| { down(ui, 196., 200.); for y in [220., 300., 400., 500.] { mv(ui, 196., y); } up(ui, 196., 500.); }),
        after(1500, |ui| tap(ui, 196., 174.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_section(), 1, "back at the top")),
        act(|ui| tap(ui, 196., 226.)),
        shot("10-settings-sound"),
        // The three volumes are a group of their own.
        act(|ui| tap(ui, 725., 230.)),
        act(|ui| {
            let sounds = ui.global::<Sounds>();
            assert!((sounds.get_media() - 50.).abs() <= 3. && (sounds.get_assistant(), sounds.get_notification()) == (70., 70.), "media: {}", sounds.get_media());
        }),
        to_the_end(),
        after(700, |ui| tap(ui, 934., 254.)),
        act(|ui| assert!(ui.global::<Alerts>().get_do_not_disturb(), "do not disturb")),
        shot("10b-settings-sound-end"),
        // Sendspin has a section of its own, and the arrow leads back.
        act(|ui| tap(ui, 700., 520.)),
        shot("10c-settings-sendspin"),
        act(|ui| tap(ui, 934., 186.)),
        act(|ui| assert!(!ui.global::<Player>().get_sendspin(), "Sendspin off")),
        act(|ui| tap(ui, 452., 66.)),
        shot("10d-settings-back"),
        act(|ui| tap(ui, 196., 283.)),
        shot("11-settings-voice"),
        act(|ui| tap(ui, 196., 397.)),
        shot("11-settings-network"),
        act(|ui| tap(ui, 196., 454.)),
        shot("12-settings-notifications"),
        // Searching leaves only the matching category, which moves to the top.
        act(|ui| tap(ui, 200., 104.)),
        act(|ui| type_text(ui, "Dark")),
        act(|ui| tap(ui, 196., 174.)),
        act(|ui| assert_eq!(ui.global::<Setup>().get_section(), 1, "search finds Display")),
        shot("13-settings-search"),
        act(|ui| tap(ui, 344., 104.)),
        act(|ui| tap(ui, 934., 286.)),
        act(|ui| assert!(!ui.global::<Setup>().get_dark(), "light theme")),
        shot("14-settings-light"),
        act(|ui| tap(ui, 40., 39.)),
        act(|ui| assert!(!ui.global::<Setup>().get_open(), "close button")),
    ];
    play(&ui, steps);
}

fn show_routines(ui: &rosebud::MainWindow, routines: &[(&str, bool)]) {
    let routine = |(title, confirm): &(&str, bool)| Routine { title: (*title).into(), status: "Tap to run".into(), clickable: true, confirm: *confirm, glyph: "\u{f059c}".into(), glyph_font: "Material Design Icons".into() };
    ui.global::<Home>().set_routines(ModelRc::new(VecModel::from_iter(routines.iter().map(routine))));
}

fn drag_up() -> driver::Step {
    act(|ui| {
        down(ui, 640., 500.);
        for y in [470., 400., 300., 200., 100.] {
            mv(ui, 640., y);
        }
        up(ui, 640., 100.);
    })
}
