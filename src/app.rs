//! Connects the window to the settings, the notifications and Home Assistant.
use crate::apps::{APPS_PAGE, Apps};
use crate::daemon::{Daemon, Message};
use crate::files;
use crate::embed::Look;
use crate::home_assistant::Client;
use crate::icons::Icon;
use crate::model::{self, Connection, DayEvent, Media, Model, View};
use crate::notifications::{Notification, NotificationStore};
use crate::planner::{self, Period};
use crate::presets;
use crate::qr;
use crate::settings::Settings;
use crate::sync::{self, Shared};
use crate::{
    Agenda, Alerts, Backend, CalendarDay, CalendarEvent, Clock, DashBadge, DashGroup, DashHeading, DashTile, DashboardOption, Home, Keyboard, MainWindow, MaterialPalette, MaterialSchemes, NotificationRow, Planner, PlannerBlock, PlannerDay, Player, Routine, Setup, Sounds, Voice,
    clock, logging, theme,
};
use chrono::NaiveDate;
use rosebush_protocol::{CalendarView, Event, PlaybackCommand, PlaybackState, PlayerChoices, Request, Screen, ServiceSettings, VERSION, VoiceChoices, VoicePhase, VoiceState, VolumeChange, Volumes};
use serde_json::{Value, json};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Global, Model as _, ModelRc, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

const BANNER_TIME: Duration = Duration::from_secs(6);
const MISMATCH: &str = "Rosebush does not match this display";
/// Wait for more taps before sending a new temperature.
const TEMPERATURE_DELAY: Duration = Duration::from_millis(600);
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// Seconds without the voice connection until this display looks whether its address has changed, and between two looks.
const VOICE_PATIENCE: u32 = 15;

/// Presses these keys together, for the field that has the focus.
fn press(ui: &MainWindow, keys: &[SharedString]) {
    for text in keys {
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    }
    for text in keys.iter().rev() {
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.clone() });
    }
}

struct Action {
    settings: Settings,
    domain: String,
    service: String,
    data: Value,
    /// What the entities looked like before the screen ran ahead, in case this fails.
    before: Vec<(String, Value)>,
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    settings: RefCell<Settings>,
    notifications: RefCell<NotificationStore>,
    shared: Arc<Shared>,
    view: RefCell<View>,
    tiles: Rc<VecModel<DashTile>>,
    favourites: Rc<VecModel<DashTile>>,
    actions: mpsc::Sender<Action>,
    built_in_schemes: MaterialSchemes,
    shown_minute: RefCell<String>,
    /// The picture that the Media page shows or fetches.
    art: Arc<Mutex<String>>,
    banner_timer: Timer,
    temperature_timer: Timer,
    /// The thermostat and target that `temperature_timer` will send.
    new_temperature: RefCell<Option<(String, i32)>>,
    save_timer: Timer,
    clock_timer: Timer,
    showing: Cell<bool>,
    daemon: Rc<Daemon>,
    apps: Rc<Apps>,
    /// What rosebush last said about itself.
    service: RefCell<ServiceSettings>,
    /// What plays through Sendspin.
    playback: RefCell<PlaybackState>,
    /// Its cover, with a name of its own for `Media.picture`.
    cover: RefCell<Option<(String, Vec<u8>)>>,
    covers: Cell<usize>,
    /// The colour to save as a light's new preset.
    picked: RefCell<Option<Value>>,
    /// Seconds that Home Assistant has not been using the voice satellite.
    voice_missing: Cell<u32>,
    voice_was_connected: Cell<bool>,
    /// Held by the thread that looks, so that only one runs.
    voice_look: Arc<Mutex<()>>,
    /// The address that a background thread found for `Settings::voice_address`.
    new_voice_address: Arc<Mutex<Option<String>>>,
}

impl App {
    /// Loads the settings, fills the window and starts all background work.
    /// Keep the result for as long as the window is open.
    pub fn start(ui: &MainWindow) -> Result<Rc<Self>, Box<dyn std::error::Error>> {
        let settings = Settings::load().map_err(|error| format!("Could not read the settings: {error}"))?;
        logging::init(&settings.log_level);
        let notifications = NotificationStore::load().unwrap_or_else(|error| {
            log::error!("Could not read the notification history: {error}");
            NotificationStore::default()
        });
        let shared = Shared::new(ui.as_weak());
        let daemon = Rc::new(Daemon::start(ui.as_weak()));
        let app = Rc::new(Self {
            ui: ui.as_weak(),
            notifications: RefCell::new(notifications),
            actions: start_actions(shared.clone()),
            shared,
            view: RefCell::default(),
            tiles: Rc::default(),
            favourites: Rc::default(),
            built_in_schemes: ui.global::<crate::Theme>().get_schemes(),
            shown_minute: RefCell::default(),
            art: Arc::default(),
            banner_timer: Timer::default(),
            temperature_timer: Timer::default(),
            new_temperature: RefCell::default(),
            save_timer: Timer::default(),
            clock_timer: Timer::default(),
            showing: Cell::new(false),
            apps: Apps::start(ui, daemon.clone()),
            daemon,
            service: RefCell::default(),
            playback: RefCell::default(),
            cover: RefCell::default(),
            covers: Cell::default(),
            picked: RefCell::default(),
            voice_missing: Cell::default(),
            voice_was_connected: Cell::default(),
            voice_look: Arc::default(),
            new_voice_address: Arc::default(),
            settings: RefCell::new(settings),
        });
        app.show_settings(ui);
        app.connect_callbacks(ui);
        ui.global::<Home>().set_tiles(ModelRc::from(app.tiles.clone()));
        ui.global::<Home>().set_favourites(ModelRc::from(app.favourites.clone()));
        ui.global::<Home>().set_dim_screen(true);
        app.show(ui, &View::default());
        app.refresh();
        app.tick();
        let weak = Rc::downgrade(&app);
        app.clock_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            if let Some(app) = weak.upgrade() {
                app.tick();
            }
        });
        sync::connect(&app.shared, app.settings.borrow().clone());
        Ok(app)
    }

    /// Wraps a method so that a window callback can call it.
    fn handler<A: 'static>(self: &Rc<Self>, method: fn(&Rc<Self>, &MainWindow, A)) -> impl Fn(A) + 'static {
        let app = Rc::downgrade(self);
        move |argument| {
            if let Some(app) = app.upgrade()
                && let Some(ui) = app.ui.upgrade()
            {
                method(&app, &ui, argument);
            }
        }
    }

    fn connect_callbacks(self: &Rc<Self>, ui: &MainWindow) {
        macro_rules! on {
            ($global:ident . $callback:ident () => $method:expr) => {{
                let handle = self.handler::<()>($method);
                ui.global::<$global>().$callback(move || handle(()));
            }};
            ($global:ident . $callback:ident ($one:ident) => $method:expr) => {
                ui.global::<$global>().$callback(self.handler($method));
            };
            ($global:ident . $callback:ident ($one:ident, $two:ident) => $method:expr) => {{
                let handle = self.handler($method);
                ui.global::<$global>().$callback(move |$one, $two| handle(($one, $two)));
            }};
        }

        on!(Backend.on_refresh() => |app, _, ()| app.refresh());
        let notify = self.handler(|app, ui, notification| app.receive(ui, notification));
        ui.global::<Backend>().on_notify(move |title, message, source, tag| notify(Notification { tag: tag.into(), ..Notification::new(&title, &message, &source) }));
        on!(Backend.on_clear_notification(tag) => |app, ui, tag: SharedString| app.change_notifications(ui, |store| store.clear_tag(&tag)));

        on!(Home.on_popup_opened() => |app, ui, ()| app.show_popup(ui));
        on!(Home.on_request_switch(entity, on) => |app, _, (entity, on): (SharedString, bool)| {
            app.act(vec![entity.into()], "light", if on { "turn_on" } else { "turn_off" }, json!({}), |state| set_on(state, on));
        });
        on!(Home.on_request_level(entity, level) => |app, _, (entity, level): (SharedString, f32)| {
            app.act(vec![entity.into()], "light", "turn_on", json!({"brightness_pct": level.round() as i32}), |state| {
                set_on(state, true);
                state["attributes"]["brightness"] = json!((level * 2.55).round());
            });
        });
        on!(Home.on_request_colour(entity, colour) => |app, _, (entity, colour): (SharedString, i32)| app.apply_preset(entity.into(), colour as usize));
        on!(Home.on_picker_opened() => |app, ui, ()| {
            let state = app.shared.model().states.get(ui.global::<Home>().get_popup_entity().as_str()).cloned();
            app.pick(ui, state.as_ref().and_then(presets::current));
        });
        on!(Home.on_request_pick_colour(hue, saturation) => |app, ui, (hue, saturation): (f32, f32)| {
            app.try_colour(ui, json!({"hs_color": [hue.round(), saturation.round()]}));
        });
        on!(Home.on_request_pick_temperature(share) => |app, ui, share: f32| {
            let (low, high) = app.shared.model().states.get(ui.global::<Home>().get_popup_entity().as_str()).map(presets::limits).unwrap_or((2700, 6500));
            app.try_colour(ui, json!({"color_temp_kelvin": low + (f64::from(share) * (high - low) as f64).round() as i64}));
        });
        on!(Home.on_request_save_preset() => |app, ui, ()| app.save_preset(ui));
        on!(Home.on_request_temperature(entity, target) => |app, _, (entity, target): (SharedString, i32)| app.set_temperature(entity.into(), target));
        on!(Home.on_request_routine(index) => |app, _, index: i32| app.run_routine(index));
        on!(Home.on_request_tile(entity) => |app, _, entity: SharedString| app.tap_tile(entity.into()));
        on!(Home.on_brightness_changed(level) => |app, _, level: f32| {
            app.settings.borrow_mut().device_brightness = level;
            // A drag reports many levels; write the last one only.
            app.save_timer.start(TimerMode::SingleShot, SAVE_DELAY, app.timer(|app| app.save()));
        });

        on!(Planner.on_opened() => |app, _, ()| app.change_calendar(|planner, _| planner.open()));
        on!(Planner.on_closed() => |app, _, ()| app.change_calendar(|planner, _| planner.close()));
        on!(Planner.on_period_chosen(period) => |app, _, period: i32| app.change_calendar(|planner, _| {
            planner.set_period(match period {
                0 => Period::Month,
                1 => Period::Week,
                _ => Period::Day,
            });
        }));
        on!(Planner.on_stepped(by) => |app, _, by: i32| app.change_calendar(|planner, today| planner.step(by, today)));
        on!(Planner.on_today_chosen() => |app, _, ()| app.change_calendar(|planner, _| planner.go_to_today()));
        on!(Planner.on_day_chosen(index) => |app, _, index: i32| {
            let monday_first = app.settings.borrow().week_starts_on_monday;
            app.change_calendar(|planner, today| planner.choose(index as usize, today, monday_first));
        });

        on!(Player.on_request_play_pause() => |app, ui, ()| {
            // The window shows the new state already.
            app.control_player(ui, if ui.global::<Player>().get_playing() { PlaybackCommand::Play } else { PlaybackCommand::Pause });
        });
        on!(Player.on_request_next() => |app, ui, ()| app.control_player(ui, PlaybackCommand::Next));
        on!(Player.on_request_previous() => |app, ui, ()| app.control_player(ui, PlaybackCommand::Previous));
        on!(Player.on_request_seek(position) => |app, ui, position: f32| {
            app.control_player(ui, PlaybackCommand::Seek(position));
        });
        on!(Player.on_request_volume(volume) => |app, ui, volume: f32| {
            if app.plays_sendspin() {
                ui.global::<Sounds>().set_media(volume);
                return app.change_volumes(ui);
            }
            app.set_media_volume(volume);
        });

        on!(Player.on_changed_setting() => |app, ui, ()| app.change_player(ui));
        on!(Sounds.on_changed_volume() => |app, ui, ()| app.change_volumes(ui));
        on!(Sounds.on_upload(open) => |app, _, open: bool| {
            app.request(&Request::Upload { open });
        });
        on!(Sounds.on_reset_sound() => |app, _, ()| {
            app.request(&Request::ResetSound);
        });

        on!(Alerts.on_opened() => |app, ui, ()| {
            app.show_notifications(ui);
            app.notifications.borrow_mut().mark_all_read();
            ui.global::<Alerts>().set_unread(0);
            app.save_notifications();
        });
        on!(Alerts.on_cleared() => |app, ui, ()| app.change_notifications(ui, NotificationStore::clear));
        on!(Alerts.on_dismissed(id) => |app, ui, id: SharedString| {
            if let Ok(id) = id.parse() {
                app.change_notifications(ui, |store| store.dismiss(id));
            }
        });
        on!(Alerts.on_do_not_disturb_changed(on) => |app, _, on: bool| {
            app.settings.borrow_mut().do_not_disturb = on;
            app.save();
        });

        on!(Backend.on_daemon_spoke() => |app, ui, ()| app.hear_daemon(ui));
        on!(Voice.on_tapped() => |app, _, ()| {
            app.request(&Request::Tap);
        });
        on!(Voice.on_finished_speaking() => |app, _, ()| {
            app.request(&Request::EndOfSpeech);
        });
        on!(Voice.on_list_devices() => |app, _, ()| {
            app.request(&Request::ListDevices);
        });
        on!(Voice.on_choose_assistant(name) => |app, _, name: SharedString| app.choose_assistant(&name));
        on!(Voice.on_pair() => |app, ui, ()| app.pair_voice(ui));
        on!(Voice.on_changed_setting() => |app, ui, ()| app.change_voice(ui));

        on!(Keyboard.on_key(text) => |_, ui, text: SharedString| press(ui, &[text]));
        // The usual shortcut, which text fields understand on every system.
        on!(Keyboard.on_paste() => |_, ui, ()| press(ui, &[Key::Control.into(), "v".into()]));

        on!(Setup.on_connect() => |app, ui, ()| app.connect(ui));
        on!(Setup.on_changed_setting() => |app, ui, ()| app.change_settings(ui));
        on!(Setup.on_send_test() => |app, ui, ()| app.receive(ui, Notification::new("Test", "Notifications work on this display.", "test")));
    }

    fn timer(self: &Rc<Self>, method: fn(&Rc<Self>)) -> impl FnMut() + 'static {
        let app = Rc::downgrade(self);
        move || {
            if let Some(app) = app.upgrade() {
                method(&app);
            }
        }
    }

    // Settings

    fn show_settings(&self, ui: &MainWindow) {
        let settings = self.settings.borrow();
        let setup = ui.global::<Setup>();
        setup.set_url(settings.home_assistant_url.as_str().into());
        setup.set_token(settings.home_assistant_token.as_str().into());
        setup.set_dashboard(settings.dashboard_path.as_str().into());
        setup.set_use_24_hour(settings.use_24_hour_mode);
        setup.set_monday_first(settings.week_starts_on_monday);
        setup.set_return_after(settings.return_after_minutes.min(24 * 60) as i32);
        setup.set_return_to(settings.return_to.as_str().into());
        self.apps.show_return();
        setup.set_dark(settings.dark_mode);
        setup.set_seed(settings.theme_seed.as_str().into());
        setup.set_browser_mod(settings.browser_mod_enabled);
        setup.set_browser_id(settings.browser_mod_browser_id.as_str().into());
        setup.set_log_level(settings.log_level.as_str().into());
        let keyboard = ui.global::<Keyboard>();
        keyboard.set_enabled(settings.keyboard.enabled);
        keyboard.set_number_row(settings.keyboard.number_row);
        keyboard.set_borders(settings.keyboard.borders);
        keyboard.set_popups(settings.keyboard.popups);
        // The Raspberry Pi has no clipboard that anything else could fill.
        keyboard.set_can_paste(!cfg!(feature = "kiosk"));
        keyboard.set_alternative(if cfg!(target_os = "android") { "Android's keyboard" } else { "Off" }.into());
        ui.global::<Home>().set_screen_brightness(settings.device_brightness.clamp(5., 100.));
        ui.global::<Alerts>().set_do_not_disturb(settings.do_not_disturb);
        self.show_theme(ui, &settings);
        self.show_folders(ui);
        self.show_service(ui);
        self.show_notifications(ui);
    }

    fn show_folders(&self, ui: &MainWindow) {
        let (setup, data) = (ui.global::<Setup>(), rosebush_protocol::data_directory());
        setup.set_data_folder(files::short(&data).into());
        setup.set_shared_folder(files::short(&rosebush_protocol::apps::shared_folder(&data)).into());
        setup.set_data_is_usual(data == rosebush_protocol::home_directory());
        setup.set_data_can_move(!cfg!(target_os = "android"));
    }

    fn show_theme(&self, ui: &MainWindow, settings: &Settings) {
        let schemes = theme::schemes_from_seed(&settings.theme_seed).unwrap_or_else(|| self.built_in_schemes.clone());
        self.apps.set_look(Look { schemes: theme::to_value(&schemes), dark: settings.dark_mode, use_24_hour: settings.use_24_hour_mode, week_starts_on_monday: settings.week_starts_on_monday });
        ui.global::<MaterialPalette>().set_schemes(schemes);
    }

    fn save(&self) {
        if let Err(error) = self.settings.borrow().save() {
            log::error!("Could not save the settings: {error}");
            self.banner("Could not save the settings", &error.to_string());
        }
    }

    fn connect(self: &Rc<Self>, ui: &MainWindow) {
        let setup = ui.global::<Setup>();
        {
            let mut settings = self.settings.borrow_mut();
            settings.home_assistant_url = setup.get_url().trim().trim_end_matches('/').to_owned();
            let token = setup.get_token().trim().to_owned();
            if settings.home_assistant_token != token {
                // Perhaps another Home Assistant, which gets this display only when someone asks for it.
                settings.voice_address.clear();
            }
            settings.home_assistant_token = token;
        }
        self.save();
        self.daemon.send(&Request::HomeAssistant { address: self.settings.borrow().home_assistant_url.clone() });
        sync::connect(&self.shared, self.settings.borrow().clone());
    }

    /// The address and token wait for `connect`, because they may be half typed.
    fn change_settings(self: &Rc<Self>, ui: &MainWindow) {
        let setup = ui.global::<Setup>();
        let before = self.settings.borrow().clone();
        {
            let mut settings = self.settings.borrow_mut();
            settings.dashboard_path = setup.get_dashboard().into();
            settings.use_24_hour_mode = setup.get_use_24_hour();
            settings.week_starts_on_monday = setup.get_monday_first();
            settings.return_after_minutes = setup.get_return_after().max(0) as u32;
            settings.return_to = setup.get_return_to().into();
            settings.dark_mode = setup.get_dark();
            settings.theme_seed = setup.get_seed().into();
            settings.browser_mod_enabled = setup.get_browser_mod();
            settings.log_level = setup.get_log_level().into();
            let keyboard = ui.global::<Keyboard>();
            settings.keyboard = crate::settings::Keyboard { enabled: keyboard.get_enabled(), number_row: keyboard.get_number_row(), borders: keyboard.get_borders(), popups: keyboard.get_popups() };
        }
        let after = self.settings.borrow().clone();
        self.save();
        self.apps.show_return();
        logging::set_level(&after.log_level);
        self.daemon.send(&Request::LogLevel { level: after.log_level.clone() });
        self.show_theme(ui, &after);
        self.show_player(ui, &self.view.borrow().media);
        self.shown_minute.borrow_mut().clear();
        self.tick();
        if (&before.dashboard_path, before.browser_mod_enabled) != (&after.dashboard_path, after.browser_mod_enabled) {
            sync::connect(&self.shared, after);
        }
    }

    // Sound and voice

    fn hear_daemon(self: &Rc<Self>, ui: &MainWindow) {
        while let Some(message) = self.daemon.receive() {
            match message {
                Message::Connected => {
                    let settings = self.settings.borrow();
                    self.daemon.send(&Request::HomeAssistant { address: settings.home_assistant_url.clone() });
                    self.daemon.send(&Request::LogLevel { level: settings.log_level.clone() });
                }
                Message::Disconnected => {
                    log::warn!("Lost rosebush");
                    Self::show_conversation(ui, &VoiceState::default());
                    self.show_cover(ui, Vec::new());
                    self.show_playback(ui, PlaybackState::default());
                    Self::show_upload(ui, "", "");
                    self.apps.clear();
                }
                Message::Event(Event::Settings(service)) => {
                    if service.version != VERSION {
                        log::error!("rosebud and rosebush come from different versions. Install both again.");
                        self.banner(MISMATCH, "rosebud and rosebush are different versions. Install both again.");
                        // It stays until someone swipes it away or the versions match.
                        self.banner_timer.stop();
                    } else if ui.global::<Alerts>().get_banner_title() == MISMATCH {
                        ui.global::<Alerts>().set_banner_title("".into());
                    }
                    *self.service.borrow_mut() = service;
                    self.show_service(ui);
                    // The model may have been waiting for the hardware address.
                    self.refresh();
                }
                Message::Event(Event::Playback(state)) => self.show_playback(ui, state),
                Message::Event(Event::Control { command }) => {
                    if !ui.global::<Player>().get_available() {
                        self.banner("Nothing is playing", "There is no player to control.");
                    } else if !self.plays_sendspin() {
                        self.control_player(ui, command);
                    } else if let Some(command) = { let playback = self.playback.borrow(); playback.accepted(command) } {
                        self.control_sendspin(ui, command);
                    } else {
                        self.banner("The player cannot do that", "It did not change anything.");
                    }
                }
                Message::Event(Event::ChangeVolume { change }) => self.change_volume(ui, change),
                Message::Event(Event::Open { screen }) => self.open(ui, screen),
                Message::Event(Event::Cover { image }) => self.show_cover(ui, image),
                Message::Event(Event::Voice(state)) => Self::show_conversation(ui, &state),
                Message::Event(Event::Devices { microphones, speakers }) => {
                    let list = |names: Vec<String>| ModelRc::new(VecModel::from_iter(names.into_iter().map(SharedString::from)));
                    let voice = ui.global::<Voice>();
                    voice.set_microphones(list(microphones));
                    voice.set_speakers(list(speakers));
                }
                Message::Event(Event::Upload { address, problem }) => Self::show_upload(ui, &address, &problem),
                Message::Event(Event::Apps { apps }) => self.apps.show_list(apps),
                Message::Event(Event::AppView { app, view, root }) => self.apps.show_view(app, view, root),
                Message::Event(Event::AppProperties { app, global, values }) => self.apps.set_properties(app, global, values),
                Message::Event(Event::AppDialog { app, dialog }) => self.apps.ask(app, dialog),
                Message::Event(Event::AppDialogClosed { app, dialog }) => self.apps.close_dialog(&app, dialog),
                Message::Event(Event::AppNotification { message, tag, .. }) if message.is_empty() => self.change_notifications(ui, |store| store.clear_tag(&tag)),
                Message::Event(Event::AppNotification { title, message, tag }) => self.receive(ui, Notification { tag, ..Notification::new(&title, &message, "app") }),
                Message::Event(Event::DataMoved { problem }) => {
                    ui.global::<Setup>().set_data_note(if problem.is_empty() { "Everything has moved.".into() } else { problem.as_str().into() });
                    if problem.is_empty() {
                        // What changed here while it moved.
                        self.save();
                        self.save_notifications();
                        self.show_folders(ui);
                    } else {
                        self.banner("The data did not move", &problem);
                    }
                }
                Message::Event(Event::Log { time, level, text }) => logging::add(time, &level, &text),
            }
        }
    }

    /// Sends what someone just asked for, or says why that did not work.
    fn request(&self, request: &Request) -> bool {
        let sent = self.daemon.send(request);
        if !sent {
            self.banner("Sound and voice are not running", "The service rosebush has stopped or is still starting.");
        }
        sent
    }

    fn show_conversation(ui: &MainWindow, state: &VoiceState) {
        let phase = match state.phase {
            VoicePhase::Idle => "",
            VoicePhase::Listening | VoicePhase::Dictating => "listening",
            VoicePhase::Thinking => "thinking",
            VoicePhase::Speaking => "speaking",
            VoicePhase::Ringing => "ringing",
        };
        let voice = ui.global::<Voice>();
        voice.set_dictating(state.phase == VoicePhase::Dictating);
        voice.set_phase(phase.into());
        voice.set_heard(state.heard.as_str().into());
        voice.set_reply(state.reply.as_str().into());
        voice.set_note(state.note.as_str().into());
        voice.set_connected(state.connected);
    }

    fn show_service(&self, ui: &MainWindow) {
        let service = self.service.borrow();
        let choices = &service.choices;
        let voice = ui.global::<Voice>();
        voice.set_enabled(choices.enabled);
        voice.set_microphone_on(!choices.microphone_muted);
        voice.set_wake_word(choices.wake_word.as_str().into());
        voice.set_wake_phrase(service.wake_words.iter().find(|word| word.id == choices.wake_word).map_or("", |word| word.phrase.as_str()).into());
        voice.set_microphone(choices.microphone.as_str().into());
        voice.set_speaker(choices.speaker.as_str().into());
        voice.set_name(service.name.as_str().into());
        voice.set_key(service.key.as_str().into());
        voice.set_port(service.port.into());
        let words = service.wake_words.iter().map(|word| (word.phrase.as_str(), word.id.as_str())).chain([("Off", "")]);
        voice.set_wake_words(ModelRc::new(VecModel::from_iter(words.map(|(title, path)| DashboardOption { title: title.into(), path: path.into() }))));
        let player = ui.global::<Player>();
        player.set_sendspin(service.player.enabled);
        player.set_speaker_delay(service.player.delay.into());
        if self.plays_sendspin() {
            player.set_volume(service.volumes.media.into());
        }
        let sounds = ui.global::<Sounds>();
        sounds.set_media(service.volumes.media.into());
        sounds.set_assistant(service.volumes.assistant.into());
        sounds.set_notification(service.volumes.notification.into());
        sounds.set_own_sound(service.notification_sound.as_str().into());
    }

    /// Adds this display to Home Assistant, so nobody has to type the key there.
    fn pair_voice(&self, ui: &MainWindow) {
        let (settings, service) = (self.settings.borrow().clone(), self.service.borrow().clone());
        let voice = ui.global::<Voice>();
        voice.set_pairing(true);
        voice.set_pair_status("Adding this display…".into());
        let (window, new_address) = (self.ui.clone(), self.new_voice_address.clone());
        thread::spawn(move || {
            let added = Client::new(&settings.home_assistant_url, &settings.home_assistant_token).and_then(|client| {
                let host = client.own_address()?;
                client.add_esphome_device(&host, service.port, &service.key)?;
                *new_address.lock().unwrap() = Some(host);
                Ok(())
            });
            match &added {
                Ok(()) => log::info!("Added this display to Home Assistant"),
                Err(error) => log::error!("{error}"),
            }
            let _ = window.upgrade_in_event_loop(move |ui| {
                let voice = ui.global::<Voice>();
                voice.set_pairing(false);
                voice.set_pair_status(added.err().unwrap_or_else(|| "Added. Waiting for Home Assistant to connect.".into()).into());
            });
        });
    }

    /// Home Assistant keeps calling the address where it added this display. After a change, for example to a VPN
    /// where it cannot discover anything, tells it the new one. Called every second.
    fn follow_address(&self, ui: &MainWindow) {
        if let Some(address) = self.new_voice_address.lock().unwrap().take()
            && self.settings.borrow().voice_address != address
        {
            self.settings.borrow_mut().voice_address = address;
            self.save();
        }
        let voice = ui.global::<Voice>();
        let connected = voice.get_connected();
        let just_connected = connected && !self.voice_was_connected.replace(connected);
        let usable = voice.get_enabled() && !voice.get_pairing() && self.shared.model().connection == Connection::Connected;
        if connected || !usable {
            self.voice_missing.set(0);
        } else {
            self.voice_missing.set(self.voice_missing.get() + 1);
        }
        let look = self.voice_missing.get() >= VOICE_PATIENCE && !self.settings.borrow().voice_address.is_empty();
        if !just_connected && !look {
            return;
        }
        self.voice_missing.set(0);
        let (settings, service) = (self.settings.borrow().clone(), self.service.borrow().clone());
        let (new_address, looking) = (self.new_voice_address.clone(), self.voice_look.clone());
        thread::spawn(move || {
            let Ok(_only) = looking.try_lock() else { return };
            let found = Client::new(&settings.home_assistant_url, &settings.home_assistant_token).and_then(|client| {
                let host = client.own_address()?;
                if look && host != settings.voice_address {
                    client.add_esphome_device(&host, service.port, &service.key)?;
                    log::info!("Told Home Assistant the new address of this display");
                }
                Ok(host)
            });
            match found {
                Ok(host) => *new_address.lock().unwrap() = Some(host),
                Err(error) => log::warn!("Could not tell Home Assistant the address of this display: {error}"),
            }
        });
    }

    fn change_voice(&self, ui: &MainWindow) {
        let voice = ui.global::<Voice>();
        let choices = VoiceChoices {
            enabled: voice.get_enabled(),
            microphone_muted: !voice.get_microphone_on(),
            wake_word: voice.get_wake_word().into(),
            microphone: voice.get_microphone().into(),
            speaker: voice.get_speaker().into(),
        };
        // The service answers with its new settings. Without it, go back to the old ones.
        if !self.request(&Request::SetVoice(choices)) {
            self.show_service(ui);
        }
    }

    // Sendspin

    fn show_playback(self: &Rc<Self>, ui: &MainWindow, state: PlaybackState) {
        ui.global::<Player>().set_server(state.server.as_str().into());
        *self.playback.borrow_mut() = state;
        // Brings the player in Home Assistant up to date, in case that is the one to show.
        self.refresh();
        self.show_player(ui, &self.view.borrow().media);
    }

    fn show_cover(&self, ui: &MainWindow, image: Vec<u8>) {
        self.covers.set(self.covers.get() + 1);
        *self.cover.borrow_mut() = (!image.is_empty()).then(|| (format!("sendspin cover {}", self.covers.get()), image));
        self.show_player(ui, &self.view.borrow().media);
    }

    fn sendspin_media(&self, home: &Media) -> Option<Media> {
        let service = self.service.borrow();
        let mut media = Media::from_sendspin(&self.playback.borrow(), &service.name, service.volumes.media, home, clock::now())?;
        if let Some((name, _)) = &*self.cover.borrow() {
            media.picture = name.clone();
        }
        Some(media)
    }

    /// Whether the player on the screen is this display's own.
    fn plays_sendspin(&self) -> bool {
        self.sendspin_media(&self.view.borrow().media).is_some()
    }

    fn control_sendspin(&self, ui: &MainWindow, command: PlaybackCommand) {
        if !self.request(&Request::Playback { command }) {
            self.show_player(ui, &self.view.borrow().media);
        }
    }

    /// For the player on the screen, here or in Home Assistant.
    fn control_player(self: &Rc<Self>, ui: &MainWindow, command: PlaybackCommand) {
        if self.plays_sendspin() {
            return self.control_sendspin(ui, command);
        }
        let playing = |state: &mut Value, playing: bool| state["state"] = if playing { "playing" } else { "paused" }.into();
        match command {
            PlaybackCommand::Play => self.media("media_play", json!({}), |state| playing(state, true)),
            PlaybackCommand::Pause => self.media("media_pause", json!({}), |state| playing(state, false)),
            PlaybackCommand::Stop => self.media("media_stop", json!({}), |_| {}),
            PlaybackCommand::Next => self.media("media_next_track", json!({}), |_| {}),
            PlaybackCommand::Previous => self.media("media_previous_track", json!({}), |_| {}),
            PlaybackCommand::Seek(position) => self.media("media_seek", json!({"seek_position": position.round()}), |state| {
                state["attributes"]["media_position"] = json!(position);
                state["attributes"]["media_position_updated_at"] = clock::now().to_rfc3339().into();
            }),
            // Home Assistant's words are the same.
            PlaybackCommand::Repeat(repeat) => self.media("repeat_set", json!({"repeat": repeat}), |state| state["attributes"]["repeat"] = json!(repeat)),
            PlaybackCommand::Shuffle(on) => self.media("shuffle_set", json!({"shuffle": on}), |state| state["attributes"]["shuffle"] = json!(on)),
        }
    }

    /// Of the player in Home Assistant, in percent.
    fn set_media_volume(self: &Rc<Self>, volume: f32) {
        let volume = f64::from(volume.round()) / 100.;
        self.media("volume_set", json!({"volume_level": volume}), |state| state["attributes"]["volume_level"] = json!(volume));
    }

    /// Asked for by voice: whatever plays gets louder or quieter, or this display if nothing does.
    fn change_volume(self: &Rc<Self>, ui: &MainWindow, change: VolumeChange) {
        let home = self.view.borrow().media.clone();
        let volume = if home.playing && !self.plays_sendspin() {
            let volume = change.apply(home.volume.round() as u8);
            self.set_media_volume(volume.into());
            volume
        } else {
            let volume = change.apply(self.service.borrow().volumes.media);
            ui.global::<Sounds>().set_media(volume.into());
            self.change_volumes(ui);
            volume
        };
        self.banner("Volume", &format!("{volume}%"));
    }

    /// Asked for by voice.
    fn open(self: &Rc<Self>, ui: &MainWindow, screen: Screen) {
        ui.invoke_close_panels();
        match screen {
            Screen::ForYou => ui.set_page(0),
            Screen::Today => ui.set_page(1),
            Screen::Media => ui.set_page(2),
            Screen::HomeControl => ui.set_page(3),
            Screen::Apps => {
                self.apps.open("");
                ui.set_page(APPS_PAGE);
            }
            Screen::App(app) => self.apps.open(&app),
            Screen::Settings => ui.global::<Setup>().set_open(true),
            Screen::Calendar(view) => {
                self.change_calendar(|planner, _| {
                    planner.open();
                    if let Some(view) = view {
                        planner.set_period(match view {
                            CalendarView::Month => Period::Month,
                            CalendarView::Week => Period::Week,
                            CalendarView::Day => Period::Day,
                        });
                    }
                });
                ui.global::<Planner>().set_open(true);
            }
        }
    }

    fn change_player(&self, ui: &MainWindow) {
        let player = ui.global::<Player>();
        let choices = PlayerChoices { enabled: player.get_sendspin(), delay: player.get_speaker_delay().round() as u16 };
        // The service answers with its new settings. Without it, go back to the old ones.
        if !self.request(&Request::SetPlayer(choices)) {
            self.show_service(ui);
        }
    }

    // Volumes and the notification sound

    fn change_volumes(&self, ui: &MainWindow) {
        let sounds = ui.global::<Sounds>();
        let percent = |volume: f32| volume.round() as u8;
        let volumes = Volumes { media: percent(sounds.get_media()), assistant: percent(sounds.get_assistant()), notification: percent(sounds.get_notification()) };
        if !self.request(&Request::SetVolumes(volumes)) {
            self.show_service(ui);
        }
    }

    fn show_upload(ui: &MainWindow, address: &str, problem: &str) {
        let sounds = ui.global::<Sounds>();
        if let Some(code) = qr::code(address) {
            sounds.set_code(code);
        }
        sounds.set_upload_problem(problem.into());
        sounds.set_upload_address(address.into());
    }

    // Notifications

    fn receive(self: &Rc<Self>, ui: &MainWindow, notification: Notification) {
        log::info!("Notification from {}", notification.source);
        if !self.settings.borrow().do_not_disturb {
            self.banner(&notification.title, &notification.message);
            // Rosebud's own complaints about a tap need no sound.
            if notification.source != "rosebud" {
                self.daemon.send(&Request::Chime);
            }
        }
        self.change_notifications(ui, |store| store.push(notification));
    }

    fn change_notifications(&self, ui: &MainWindow, change: impl FnOnce(&mut NotificationStore)) {
        change(&mut self.notifications.borrow_mut());
        self.save_notifications();
        self.show_notifications(ui);
    }

    fn save_notifications(&self) {
        if let Err(error) = self.notifications.borrow().save() {
            log::error!("Could not save the notification history: {error}");
        }
    }

    fn show_notifications(&self, ui: &MainWindow) {
        let store = self.notifications.borrow();
        let rows: Vec<_> = store
            .items()
            .iter()
            .map(|item| NotificationRow {
                id: item.id.to_string().into(),
                title: if item.count > 1 { format!("{} ({})", item.title, item.count) } else { item.title.clone() }.into(),
                message: item.message.as_str().into(),
                age: item.age_label().into(),
                unread: !item.read,
            })
            .collect();
        ui.global::<Alerts>().set_items(ModelRc::new(VecModel::from(rows)));
        ui.global::<Alerts>().set_unread(store.unread() as i32);
    }

    fn banner(&self, title: &str, text: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.global::<Alerts>().set_banner_text(text.into());
        ui.global::<Alerts>().set_banner_title(title.into());
        let weak = self.ui.clone();
        self.banner_timer.start(TimerMode::SingleShot, BANNER_TIME, move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Alerts>().set_banner_title("".into());
            }
        });
    }

    // Actions

    /// Shows the expected result at once and asks Home Assistant to make it so.
    fn act(self: &Rc<Self>, entities: Vec<String>, domain: &str, service: &str, mut data: Value, expect: impl Fn(&mut Value)) {
        data["entity_id"] = json!(entities);
        // What has nothing to act on yet is not connected either.
        let known = !entities.is_empty() && entities.iter().all(|entity| !entity.is_empty());
        self.call(entities, known, domain, service, data, expect);
    }

    /// Like `act`, with data that already says what it is about. `entities` are those that change on the screen.
    fn call(self: &Rc<Self>, entities: Vec<String>, known: bool, domain: &str, service: &str, data: Value, expect: impl Fn(&mut Value)) {
        let connected = self.shared.model().connection == Connection::Connected;
        if !known || !connected {
            self.redraw();
            return self.banner("Home Assistant is not connected", "Nothing was changed.");
        }
        let mut before = Vec::new();
        {
            let mut model = self.shared.model();
            for entity in &entities {
                if let Some(state) = model.states.get_mut(entity) {
                    before.push((entity.clone(), state.clone()));
                    expect(state);
                }
            }
        }
        self.refresh();
        log::info!("{domain}.{service} for {}", entities.join(", "));
        let _ = self.actions.send(Action { settings: self.settings.borrow().clone(), domain: domain.to_owned(), service: service.to_owned(), data, before });
    }

    fn media(self: &Rc<Self>, service: &str, data: Value, expect: impl Fn(&mut Value)) {
        let entity = self.view.borrow().media.entity.clone();
        self.act(vec![entity], "media_player", service, data, expect);
    }

    fn apply_preset(self: &Rc<Self>, entity: String, index: usize) {
        let preset = self.shared.model().presets(&entity).get(index).cloned();
        if let Some(preset) = preset {
            self.apply_colour(entity, &preset);
        }
    }

    fn apply_colour(self: &Rc<Self>, entity: String, preset: &Value) {
        self.act(vec![entity], "light", "turn_on", preset.clone(), |state| {
            set_on(state, true);
            presets::show(state, preset);
        });
    }

    fn pick(&self, ui: &MainWindow, preset: Option<Value>) {
        let home = ui.global::<Home>();
        home.set_popup_has_pick(preset.is_some());
        if let Some(preset) = &preset {
            let state = self.shared.model().states.get(home.get_popup_entity().as_str()).cloned().unwrap_or_default();
            home.set_popup_picked(theme::rgb(presets::rgb(preset, &state)));
        }
        *self.picked.borrow_mut() = preset;
    }

    /// Shows a colour on the light itself, before someone saves it.
    fn try_colour(self: &Rc<Self>, ui: &MainWindow, preset: Value) {
        self.apply_colour(ui.global::<Home>().get_popup_entity().into(), &preset);
        self.pick(ui, Some(preset));
    }

    fn save_preset(&self, ui: &MainWindow) {
        if let Some(preset) = self.picked.take() {
            sync::save_preset(&self.shared, self.settings.borrow().clone(), ui.global::<Home>().get_popup_entity().into(), preset);
        }
    }

    fn set_temperature(self: &Rc<Self>, entity: String, target: i32) {
        if self.new_temperature.borrow().as_ref().is_some_and(|(waiting, _)| *waiting != entity) {
            self.send_temperature();
        }
        *self.new_temperature.borrow_mut() = Some((entity, target));
        self.redraw();
        // Every tap restarts the timer, so only the final temperature goes out.
        self.temperature_timer.start(TimerMode::SingleShot, TEMPERATURE_DELAY, self.timer(Self::send_temperature));
    }

    fn send_temperature(self: &Rc<Self>) {
        let Some((entity, target)) = self.new_temperature.take() else { return };
        self.act(vec![entity], "climate", "set_temperature", json!({"temperature": target}), |state| state["attributes"]["temperature"] = target.into());
    }

    /// The target to show: the one still waiting to be sent, if any.
    fn shown_target(&self, entity: &str, target: i32) -> i32 {
        self.new_temperature.borrow().as_ref().filter(|(waiting, _)| waiting == entity).map_or(target, |(_, new)| *new)
    }

    fn run_routine(self: &Rc<Self>, index: i32) {
        let Some(routine) = self.view.borrow().routines.get(index as usize).cloned() else { return };
        let started = clock::now().to_rfc3339();
        let entities = Some(routine.entity).filter(|entity| !entity.is_empty()).into_iter().collect();
        let (domain, service) = (routine.domain.as_str(), routine.service.as_str());
        let mut data = routine.data;
        if data.as_object().is_some_and(serde_json::Map::is_empty) {
            data["entity_id"] = json!(entities);
        }
        self.call(entities, true, domain, service, data, |state| match (domain, service) {
            ("script", "turn_on") => state["state"] = "on".into(),
            ("scene", "turn_on") | ("button" | "input_button", "press") => state["state"] = started.as_str().into(),
            (_, "toggle") => {
                let on = state["state"] == "on";
                set_on(state, !on);
            }
            _ => {}
        });
    }

    fn tap_tile(self: &Rc<Self>, entity: String) {
        let Some(service) = model::action(&entity) else { return };
        let domain = match entity.split('.').next() {
            Some("light") => "light",
            Some("switch") => "switch",
            Some("input_boolean") => "input_boolean",
            Some("fan") => "fan",
            Some("button") => "button",
            Some("input_button") => "input_button",
            Some("script") => "script",
            Some("scene") => "scene",
            Some("media_player") => "media_player",
            _ => return,
        };
        self.act(vec![entity], domain, service, json!({}), |state| {
            if service == "toggle" {
                let on = state["state"] == "on";
                set_on(state, !on);
            }
        });
    }

    fn change_calendar(self: &Rc<Self>, change: impl FnOnce(&mut planner::Planner, NaiveDate)) {
        change(&mut self.shared.model().planner, clock::now().date_naive());
        sync::fetch_shown_month(&self.shared, self.settings.borrow().clone());
        self.refresh();
    }

    // Showing the model

    fn tick(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.follow_address(&ui);
        let setup = ui.global::<Setup>();
        if setup.get_open() && setup.get_section() == 4 {
            let lines: Vec<SharedString> = logging::lines().into_iter().map(Into::into).collect();
            if !setup.get_logs().iter().eq(lines.iter().cloned()) {
                setup.set_logs(ModelRc::new(VecModel::from(lines)));
            }
        }
        // Nobody can scan the code any more.
        if !ui.global::<Sounds>().get_upload_address().is_empty() && !(setup.get_open() && setup.get_section() == 5) {
            self.daemon.send(&Request::Upload { open: false });
        }
        let now = clock::now();
        let time = now.format(if self.settings.borrow().use_24_hour_mode { "%H:%M" } else { "%-I:%M" }).to_string();
        if *self.shown_minute.borrow() == time {
            return;
        }
        let clock = ui.global::<Clock>();
        clock.set_time(time.as_str().into());
        clock.set_weekday(now.format("%A").to_string().into());
        clock.set_date(now.format("%B %-d").to_string().into());
        clock.set_greeting(model::greeting(now).into());
        *self.shown_minute.borrow_mut() = time;
        // The next event, the alarm and the ages all depend on the time.
        self.refresh();
        if !ui.global::<Alerts>().get_panel_open() {
            self.show_notifications(&ui);
        }
    }

    /// Copies the model to the window even where the app thinks nothing changed,
    /// because the window ran ahead of a request that did not happen.
    fn redraw(self: &Rc<Self>) {
        if let Some(ui) = self.ui.upgrade() {
            let view = self.view.borrow().clone();
            self.show(&ui, &view);
        }
    }

    fn refresh(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.showing.replace(true) {
            return;
        }
        let model = self.shared.model();
        let view = model.view(&self.settings.borrow(), clock::now());
        self.show_connection(&ui, &model);
        drop(model);
        if *self.view.borrow() != view {
            self.show(&ui, &view);
            *self.view.borrow_mut() = view;
        }
        self.show_popup(&ui);
        self.showing.set(false);
    }

    fn show_connection(&self, ui: &MainWindow, model: &Model) {
        let (note, status) = match &model.connection {
            Connection::NotSetUp => ("Home Assistant is not set up", "Enter the address and a token to connect.".to_owned()),
            Connection::Connecting => ("Connecting…", "Connecting…".to_owned()),
            Connection::Connected => ("", "Connected".to_owned()),
            Connection::Failed(error) => ("Home Assistant is offline", error.clone()),
        };
        ui.global::<Home>().set_connection_note(note.into());
        let setup = ui.global::<Setup>();
        setup.set_status(status.into());
        let connected = model.connection == Connection::Connected;
        setup.set_notify_action(if connected { model.notify_action.as_str() } else { "Home Assistant is not connected" }.into());
        let options: Vec<_> = model.dashboards.iter().map(|(title, path)| DashboardOption { title: title.into(), path: path.into() }).collect();
        if !setup.get_dashboards().iter().eq(options.iter().cloned()) {
            setup.set_dashboards(ModelRc::new(VecModel::from(options)));
        }
        self.show_assistant(ui, model);
    }

    /// Home Assistant keeps the choice of assistant, as an entity of this display's device.
    fn show_assistant(&self, ui: &MainWindow, model: &Model) {
        let entity = model.assistants.get(&self.service.borrow().mac.to_lowercase());
        let state = entity.filter(|_| model.connection == Connection::Connected).and_then(|entity| model.states.get(entity));
        let names = state.and_then(|state| state["attributes"]["options"].as_array()).into_iter().flatten().filter_map(Value::as_str);
        // Home Assistant's word for the assistant that is marked with a star there.
        let options: Vec<_> = names.map(|name| DashboardOption { title: if name == "preferred" { "Preferred" } else { name }.into(), path: name.into() }).collect();
        let voice = ui.global::<Voice>();
        voice.set_assistant(state.and_then(|state| state["state"].as_str()).unwrap_or_default().into());
        if !voice.get_assistants().iter().eq(options.iter().cloned()) {
            voice.set_assistants(ModelRc::new(VecModel::from(options)));
        }
    }

    fn choose_assistant(self: &Rc<Self>, name: &str) {
        let entity = self.shared.model().assistants.get(&self.service.borrow().mac.to_lowercase()).cloned().unwrap_or_default();
        self.act(vec![entity], "select", "select_option", json!({"option": name}), |state| state["state"] = name.into());
    }

    fn show(self: &Rc<Self>, ui: &MainWindow, view: &View) {
        let home = ui.global::<Home>();
        home.set_light_entity(view.light.entity.as_str().into());
        home.set_light_name(view.light.name.as_str().into());
        home.set_light_available(view.light.available);
        home.set_lights_on(view.light.on);
        home.set_lights_level(view.light.level);
        home.set_climate_entity(view.climate.entity.as_str().into());
        home.set_climate_available(view.climate.available);
        home.set_target_temperature(self.shown_target(&view.climate.entity, view.climate.target));
        home.set_target_minimum(view.climate.minimum);
        home.set_target_maximum(view.climate.maximum);
        home.set_climate_status(view.climate.status.as_str().into());
        let routines: Vec<_> = view.routines.iter().map(|routine| {
            let (glyph, glyph_font) = glyph(routine.icon);
            Routine { title: routine.title.as_str().into(), status: routine.status.as_str().into(), glyph, glyph_font, clickable: routine.clickable, confirm: routine.confirm }
        }).collect();
        // Replacing the list would forget that one of them is waiting for a second tap.
        if !home.get_routines().iter().eq(routines.iter().cloned()) {
            home.set_routines(ModelRc::new(VecModel::from(routines)));
        }
        let layout = &view.layout;
        home.set_tiles_height(layout.height);
        home.set_groups(rows(&layout.groups, |group| DashGroup { x: group.x, y: group.y, width: group.width, height: group.height }));
        home.set_headings(rows(&layout.headings, |heading| DashHeading { text: heading.text.as_str().into(), x: heading.x, y: heading.y, width: heading.width }));
        home.set_badges(rows(&view.badges, |badge| {
            let (glyph, glyph_font) = glyph(badge.icon);
            DashBadge { glyph, glyph_font, text: badge.text.as_str().into(), on: badge.on }
        }));
        {
            let old = self.view.borrow();
            self.show_tiles(&self.tiles, &old.layout.tiles, &layout.tiles);
            self.show_tiles(&self.favourites, &old.favourites, &view.favourites);
        }
        if self.view.borrow().page != view.page {
            Self::show_calendar(ui, &view.page);
        }

        let agenda = ui.global::<Agenda>();
        agenda.set_weather(view.agenda.weather.as_str().into());
        agenda.set_sunny(view.agenda.sunny);
        agenda.set_alarm(view.agenda.alarm.as_str().into());
        agenda.set_next_time(view.agenda.next_time.as_str().into());
        agenda.set_next_title(view.agenda.next_title.as_str().into());
        agenda.set_next_detail(view.agenda.next_detail.as_str().into());
        agenda.set_glance(view.agenda.glance.as_str().into());

        self.show_player(ui, &view.media);
    }

    /// Shows what this display plays itself, or else the player in Home Assistant.
    fn show_player(&self, ui: &MainWindow, home: &Media) {
        let player = Player::get(ui);
        let sendspin = self.sendspin_media(home);
        let media = sendspin.as_ref().unwrap_or(home);
        player.set_available(media.available);
        player.set_playing(media.playing);
        player.set_title(media.title.as_str().into());
        player.set_artist(media.artist.as_str().into());
        player.set_playlist(media.playlist.as_str().into());
        player.set_room(media.room.as_str().into());
        player.set_length(media.length.max(1.));
        player.set_volume(media.volume);
        // The window counts the seconds itself; correct it only when it is off.
        if (player.get_position() - media.position).abs() > 2. {
            player.set_position(media.position);
        }
        self.show_art(ui, &media.picture);
    }

    fn show_calendar(ui: &MainWindow, page: &planner::Page) {
        let planner = ui.global::<Planner>();
        planner.set_period(match page.period {
            Period::Month => 0,
            Period::Week => 1,
            Period::Day => 2,
        });
        planner.set_title(page.title.as_str().into());
        planner.set_note(page.note.as_str().into());
        planner.set_shows_today(page.shows_today);
        planner.set_days(rows(&page.days, |day| PlannerDay {
            title: day.title.as_str().into(),
            weekday: day.weekday.as_str().into(),
            number: day.number.as_str().into(),
            month: day.month.as_str().into(),
            today: day.today,
            outside: day.outside,
            count: day.count,
            events: rows(&day.events, calendar_event),
            more: day.more,
        }));
        planner.set_blocks(rows(&page.blocks, |block| PlannerBlock {
            event: calendar_event(&block.event),
            column: block.column,
            start: block.start,
            length: block.length,
            lane: block.lane,
            lanes: block.lanes,
        }));
        planner.set_all_day_rows(page.all_day_rows);
        planner.set_hours(rows(&page.hours, |hour| hour.as_str().into()));
        planner.set_now_column(page.now_column);
        planner.set_now(page.now);
    }

    /// Updates tiles in place. Replacing the whole list would interrupt a drag on one of them.
    fn show_tiles(&self, rows_shown: &VecModel<DashTile>, old: &[model::Tile], new: &[model::Tile]) {
        // Other cards must not take over a drag that began on the old ones.
        if !old.iter().map(|tile| &tile.entity).eq(new.iter().map(|tile| &tile.entity)) {
            rows_shown.clear();
        }
        for (index, tile) in new.iter().enumerate() {
            // Keep the days that are there already, so a finger on one of them stays valid.
            let same = old.get(index).is_some_and(|old| old.days == tile.days);
            let days = rows_shown.row_data(index).filter(|_| same).map(|row| row.days).unwrap_or_else(|| {
                rows(&tile.days, |day| CalendarDay {
                    title: day.title.as_str().into(),
                    weekday: day.weekday.as_str().into(),
                    number: day.number.as_str().into(),
                    month: day.month.as_str().into(),
                    events: rows(&day.events, calendar_event),
                })
            });
            let (glyph, glyph_font) = glyph(tile.icon);
            let row = DashTile {
                kind: tile.kind.into(),
                x: tile.x,
                y: tile.y,
                width: tile.width,
                height: tile.height,
                entity: tile.entity.as_str().into(),
                title: tile.title.as_str().into(),
                status: tile.status.as_str().into(),
                glyph,
                glyph_font,
                on: tile.on,
                level: tile.level,
                clickable: tile.clickable,
                target: self.shown_target(&tile.entity, tile.target),
                minimum: tile.minimum,
                maximum: tile.maximum,
                days,
            };
            if index < rows_shown.row_count() {
                rows_shown.set_row_data(index, row);
            } else {
                rows_shown.push(row);
            }
        }
        while rows_shown.row_count() > new.len() {
            rows_shown.remove(rows_shown.row_count() - 1);
        }
    }

    fn show_popup(&self, ui: &MainWindow) {
        let home = ui.global::<Home>();
        let entity = home.get_popup_entity();
        let (light, list, state, can_save) = {
            let model = self.shared.model();
            (model.light(&entity), model.presets(&entity), model.states.get(entity.as_str()).cloned().unwrap_or_default(), model.light_options.contains_key(entity.as_str()))
        };
        home.set_popup_on(light.on);
        home.set_popup_level(light.level);
        home.set_popup_colour(presets::selected(&list, &state).map_or(-1, |index| index as i32));
        home.set_popup_has_temperature(presets::has_temperature(&state));
        home.set_popup_has_colour(presets::has_colour(&state));
        home.set_popup_can_save(can_save);
        let (low, high) = presets::limits(&state);
        let white = |kelvin: i64| theme::rgb(presets::rgb(&json!({"color_temp_kelvin": kelvin}), &state));
        home.set_popup_warmest(white(low));
        home.set_popup_middle(white((low + high) / 2));
        home.set_popup_coolest(white(high));
        let colours: Vec<_> = list.iter().map(|preset| theme::rgb(presets::rgb(preset, &state))).collect();
        // A new list would drop a touch in progress.
        if !home.get_popup_presets().iter().eq(colours.iter().copied()) {
            home.set_popup_presets(ModelRc::new(VecModel::from(colours)));
        }
    }

    fn show_art(&self, ui: &MainWindow, picture: &str) {
        if *self.art.lock().unwrap() == picture {
            return;
        }
        *self.art.lock().unwrap() = picture.to_owned();
        ui.global::<Player>().set_has_art(false);
        if picture.is_empty() {
            return;
        }
        let (settings, picture, window, wanted) = (self.settings.borrow().clone(), picture.to_owned(), self.ui.clone(), self.art.clone());
        let cover = self.cover.borrow().as_ref().filter(|(name, _)| *name == picture).map(|(_, image)| image.clone());
        thread::spawn(move || {
            let decoded = cover
                .map_or_else(|| Client::new(&settings.home_assistant_url, &settings.home_assistant_token).and_then(|client| client.image(&picture)), Ok)
                .and_then(|bytes| image::load_from_memory(&bytes).map_err(|error| format!("Could not read album art: {error}")));
            match decoded {
                Ok(art) => {
                    // The card is 428 pixels high; anything larger only costs memory.
                    let art = if art.width().max(art.height()) > 640 { art.thumbnail(640, 640) } else { art }.into_rgba8();
                    let pixels = SharedPixelBuffer::clone_from_slice(art.as_raw(), art.width(), art.height());
                    let _ = window.upgrade_in_event_loop(move |ui| {
                        // A slow one must not replace the picture of the next track.
                        if *wanted.lock().unwrap() != picture {
                            return;
                        }
                        ui.global::<Player>().set_art(slint::Image::from_rgba8(pixels));
                        ui.global::<Player>().set_has_art(true);
                    });
                }
                Err(error) => log::warn!("{error}"),
            }
        });
    }
}

fn rows<T, R: Clone + 'static>(items: &[T], row: impl Fn(&T) -> R) -> ModelRc<R> {
    ModelRc::new(VecModel::from_iter(items.iter().map(row)))
}

fn calendar_event(event: &DayEvent) -> CalendarEvent {
    CalendarEvent { title: event.title.as_str().into(), detail: event.detail.as_str().into(), calendar: event.calendar, over: event.over }
}

/// The icon's character and font, or two empty texts.
fn glyph(icon: Option<Icon>) -> (SharedString, SharedString) {
    icon.map(|icon| (icon.glyph.into(), icon.font.into())).unwrap_or_default()
}

fn set_on(state: &mut Value, on: bool) {
    state["state"] = if on { "on" } else { "off" }.into();
}

/// Runs actions one after another, so quick taps arrive in order.
fn start_actions(shared: Arc<Shared>) -> mpsc::Sender<Action> {
    let (sender, receiver) = mpsc::channel::<Action>();
    thread::spawn(move || {
        for action in receiver {
            let result = Client::new(&action.settings.home_assistant_url, &action.settings.home_assistant_token)
                .and_then(|client| client.call_service(&action.domain, &action.service, &action.data));
            if let Err(error) = result {
                log::error!("{error}");
                let mut model = shared.model();
                model.states.extend(action.before);
                drop(model);
                shared.refresh();
                shared.notify("That did not work".into(), error, "rosebud", String::new());
            }
        }
    });
    sender
}
