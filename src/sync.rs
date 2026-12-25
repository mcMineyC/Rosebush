//! Keeps the model in step with Home Assistant from a background thread.
use crate::clock;
use crate::companion::{self, Push};
use crate::home_assistant::{Card, Client, Error, Place, Session, parse_badges, parse_dashboard};
use crate::model::{Connection, IconRules, Model};
use crate::planner::month_range;
use crate::presets;
use crate::settings::Settings;
use crate::{Backend, MainWindow};
use chrono::NaiveDate;
use crate::visibility;
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const RETRY: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(70);
const CALENDARS_EVERY: Duration = Duration::from_secs(5 * 60);
/// Calendars that reload vanish for a moment, and several change at once.
const CALENDARS_SETTLE: Duration = Duration::from_secs(2);
/// Home Assistant may still be loading its integrations when this display connects.
const COMPANION_RETRY: Duration = Duration::from_secs(60);
const CLOCK_EVERY: Duration = Duration::from_secs(60 * 60);

pub struct Shared {
    model: Mutex<Model>,
    window: slint::Weak<MainWindow>,
    refresh_queued: AtomicBool,
    /// Goes up with every new connection request; older threads see that and stop.
    generation: AtomicU64,
}

impl Shared {
    pub fn new(window: slint::Weak<MainWindow>) -> Arc<Self> {
        Arc::new(Self { model: Mutex::default(), window, refresh_queued: AtomicBool::new(false), generation: AtomicU64::new(0) })
    }

    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap()
    }

    /// Asks the window to show the model. Requests that arrive together become one.
    pub fn refresh(self: &Arc<Self>) {
        if !self.refresh_queued.swap(true, Ordering::AcqRel) {
            let shared = self.clone();
            let _ = self.window.upgrade_in_event_loop(move |ui| {
                shared.refresh_queued.store(false, Ordering::Release);
                ui.global::<Backend>().invoke_refresh();
            });
        }
    }

    /// A notification with a tag replaces the earlier one with that tag.
    pub fn notify(&self, title: String, message: String, source: &'static str, tag: String) {
        let _ = self.window.upgrade_in_event_loop(move |ui| ui.global::<Backend>().invoke_notify(title.into(), message.into(), source.into(), tag.into()));
    }

    fn clear_notification(&self, tag: String) {
        let _ = self.window.upgrade_in_event_loop(move |ui| ui.global::<Backend>().invoke_clear_notification(tag.into()));
    }

    fn set_connection(self: &Arc<Self>, connection: Connection) {
        self.model().connection = connection;
        self.refresh();
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }
}

/// Connects with these settings and drops any earlier connection.
pub fn connect(shared: &Arc<Shared>, settings: Settings) {
    let generation = shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
    if !settings.is_connectable() {
        *shared.model() = Model::default();
        return shared.refresh();
    }
    log::info!("Connecting to {}", settings.home_assistant_url);
    shared.set_connection(Connection::Connecting);
    let shared = shared.clone();
    thread::spawn(move || {
        while shared.is_current(generation) {
            let Err(error) = run(&shared, generation, &settings) else { return };
            if !shared.is_current(generation) {
                return;
            }
            log::error!("{error}");
            shared.set_connection(Connection::Failed(error.to_string()));
            if matches!(error, Error::Rejected) {
                return;
            }
            thread::sleep(RETRY);
        }
    });
}

/// Returns `Ok` only when a newer connection has taken over.
fn run(shared: &Arc<Shared>, generation: u64, settings: &Settings) -> Result<(), Error> {
    let client = Client::new(&settings.home_assistant_url, &settings.home_assistant_token)?;
    let mut session = Session::open(&client)?;
    update_clock(&client);

    // Subscribe before reading the states, so no change falls in between.
    session.call(json!({"type": "subscribe_events", "event_type": "state_changed"}))??;
    if let Err(error) = session.call(json!({"type": "subscribe_events", "event_type": "lovelace_updated"}))? {
        log::warn!("Dashboard edits will not show until the next connection: {error}");
    }
    if let Err(error) = session.call(json!({"type": "subscribe_events", "event_type": "entity_registry_updated"}))? {
        log::warn!("New light presets will not show until the next connection: {error}");
    }
    // Cards can be for some users only.
    let user = session.call(json!({"type": "auth/current_user"}))?.unwrap_or_default();
    let states = session.call(json!({"type": "get_states"}))??;
    let (cards, badges) = fetch_cards(&mut session, &settings.dashboard_path)?;
    let icons = fetch_icons(&mut session)?;
    let lights: Vec<_> = states.as_array().into_iter().flatten().filter_map(|state| state["entity_id"].as_str()).filter(|entity| entity.starts_with("light.")).collect();
    let light_options = fetch_light_options(&mut session, &lights)?;
    let choices: Vec<_> = states.as_array().into_iter().flatten().filter_map(|state| state["entity_id"].as_str()).filter(|entity| entity.starts_with("select.")).collect();
    let assistants = fetch_assistants(&mut session, &choices)?;
    let mut dashboards = vec![("Overview".to_owned(), "lovelace".to_owned())];
    match session.call(json!({"type": "lovelace/dashboards/list"}))? {
        Ok(list) => dashboards.extend(list.as_array().into_iter().flatten().filter_map(|dashboard| {
            let path = dashboard["url_path"].as_str().filter(|path| *path != "lovelace")?;
            Some((dashboard["title"].as_str().unwrap_or(path).to_owned(), path.to_owned()))
        })),
        Err(error) => log::warn!("Could not list the dashboards: {error}"),
    }
    let browser_mod = if settings.browser_mod_enabled { connect_browser_mod(&mut session, &settings.browser_mod_browser_id)? } else { None };

    let mut companion = open_companion(shared, &mut session, &client, settings)?;

    let calendars = {
        let mut model = shared.model();
        if !shared.is_current(generation) {
            return Ok(());
        }
        model.states = states.as_array().into_iter().flatten().filter_map(|state| Some((state["entity_id"].as_str()?.to_owned(), state.clone()))).collect();
        (model.cards, model.badges, model.icons) = (cards, badges, icons);
        model.light_options = light_options;
        model.assistants = assistants;
        model.dashboards = dashboards;
        model.user = user["id"].as_str().unwrap_or_default().to_owned();
        model.connection = Connection::Connected;
        log::info!("Connected to Home Assistant: {} entities, {} dashboard cards", model.states.len(), model.cards.len());
        model.calendars()
    };
    shared.refresh();
    refresh_calendars(shared, generation, &client, calendars);

    session.poll_quickly(true)?;
    let (mut heard, mut pinged, mut calendars_at, mut clock_at, mut companion_at) = (Instant::now(), Instant::now(), Instant::now(), Instant::now(), Instant::now());
    while shared.is_current(generation) {
        if let Some(message) = session.next_message()? {
            heard = Instant::now();
            let event = &message["event"];
            if companion.is_some() && message["type"] == "event" && message["id"].as_u64() == companion {
                match companion::parse(event) {
                    Some(Push::Show { title, message, tag }) => shared.notify(title, message, "home_assistant", tag),
                    Some(Push::Clear { tag }) => shared.clear_notification(tag),
                    None => log::info!("Ignored a command for phones"),
                }
            } else if browser_mod.is_some() && message["id"].as_u64() == browser_mod {
                if let (Some("notification"), Some(text)) = (event["command"].as_str(), event["message"].as_str()) {
                    shared.notify("Browser Mod".into(), text.to_owned(), "browser_mod", String::new());
                }
            } else if event["event_type"] == "state_changed" {
                if apply_change(&mut shared.model(), &event["data"]) {
                    // A calendar changes state when an event starts, ends or is edited.
                    calendars_at = Instant::now().checked_sub(CALENDARS_EVERY - CALENDARS_SETTLE).unwrap_or(calendars_at);
                }
                shared.refresh();
            } else if event["event_type"] == "entity_registry_updated" {
                if let Some(light) = event["data"]["entity_id"].as_str().filter(|entity| entity.starts_with("light.")) {
                    session.poll_quickly(false)?;
                    let options = fetch_light_options(&mut session, &[light])?;
                    session.poll_quickly(true)?;
                    {
                        let mut model = shared.model();
                        model.light_options.remove(light);
                        model.light_options.extend(options);
                    }
                    shared.refresh();
                } else if let Some(choice) = event["data"]["entity_id"].as_str().filter(|entity| entity.starts_with("select.")) {
                    // Perhaps this display was just added, or its entity got another name.
                    session.poll_quickly(false)?;
                    let found = fetch_assistants(&mut session, &[choice])?;
                    session.poll_quickly(true)?;
                    shared.model().assistants.extend(found);
                    shared.refresh();
                }
            } else if event["event_type"] == "lovelace_updated" {
                session.poll_quickly(false)?;
                let (cards, badges) = fetch_cards(&mut session, &settings.dashboard_path)?;
                session.poll_quickly(true)?;
                {
                    let mut model = shared.model();
                    (model.cards, model.badges) = (cards, badges);
                }
                calendars_at = Instant::now().checked_sub(CALENDARS_EVERY).unwrap_or(calendars_at);
                shared.refresh();
            }
        }
        if heard.elapsed() > SILENCE_LIMIT {
            return Err("Home Assistant stopped answering".to_owned().into());
        }
        if pinged.elapsed() > PING_EVERY {
            pinged = Instant::now();
            session.send(json!({"type": "ping"}))?;
        }
        if calendars_at.elapsed() >= CALENDARS_EVERY {
            calendars_at = Instant::now();
            let calendars = shared.model().calendars();
            refresh_calendars(shared, generation, &client, calendars);
        }
        if companion.is_none() && companion_at.elapsed() > COMPANION_RETRY {
            companion_at = Instant::now();
            session.poll_quickly(false)?;
            companion = open_companion(shared, &mut session, &client, settings)?;
            session.poll_quickly(true)?;
            shared.refresh();
        }
        if clock_at.elapsed() > CLOCK_EVERY {
            clock_at = Instant::now();
            update_clock(&client);
        }
    }
    Ok(())
}

/// Returns whether a calendar changed.
fn apply_change(model: &mut Model, data: &Value) -> bool {
    let Some(entity) = data["entity_id"].as_str() else { return false };
    if data["new_state"].is_null() {
        model.states.remove(entity);
    } else {
        model.states.insert(entity.to_owned(), data["new_state"].clone());
    }
    entity.starts_with("calendar.")
}

fn fetch_cards(session: &mut Session, path: &str) -> Result<(Vec<Card>, Vec<Value>), String> {
    let path = path.trim_matches('/');
    // The default dashboard has no path of its own.
    let path = if path.is_empty() || path == "lovelace" { Value::Null } else { path.into() };
    Ok(match session.call(json!({"type": "lovelace/config", "url_path": path}))? {
        Ok(config) => {
            let cards = parse_dashboard(&config);
            for card in cards.iter().filter(|card| card.place != Place::HomeControl) {
                for kind in visibility::unknown_kinds(&card.visibility) {
                    log::warn!("The card {} stays hidden: Rosebud does not know \"{kind}\" conditions", card.title.as_deref().or(card.entities.first().map(String::as_str)).unwrap_or("without a name"));
                }
            }
            (cards, parse_badges(&config))
        }
        Err(error) => {
            // Home Assistant has no stored cards for a dashboard that it generates itself.
            log::warn!("No cards from this dashboard: {error}");
            Default::default()
        }
    })
}

/// The registry's options for these lights. Those that it does not know are missing from the result.
fn fetch_light_options(session: &mut Session, lights: &[&str]) -> Result<HashMap<String, Value>, String> {
    if lights.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(match session.call(json!({"type": "config/entity_registry/get_entries", "entity_ids": lights}))? {
        Ok(entries) => {
            let known = entries.as_object().into_iter().flatten().filter(|(_, entry)| entry.is_object());
            known.map(|(entity, entry)| (entity.clone(), entry["options"][presets::DOMAIN].clone())).collect()
        }
        Err(error) => {
            log::warn!("Could not fetch the light presets: {error}");
            HashMap::new()
        }
    })
}

/// Those of these `select` entities that choose the assistant of a voice satellite, by the hardware address of its device.
fn fetch_assistants(session: &mut Session, choices: &[&str]) -> Result<HashMap<String, String>, String> {
    if choices.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(match session.call(json!({"type": "config/entity_registry/get_entries", "entity_ids": choices}))? {
        Ok(entries) => {
            let satellites = entries.as_object().into_iter().flatten().filter(|(_, entry)| entry["platform"] == "esphome");
            // A second one, for a second wake word, ends in "-pipeline_2".
            satellites.filter_map(|(entity, entry)| Some((entry["unique_id"].as_str()?.strip_suffix("-pipeline")?.to_lowercase(), entity.clone()))).collect()
        }
        Err(error) => {
            log::warn!("Could not look up this display's assistant: {error}");
            HashMap::new()
        }
    })
}

/// Adds a colour to the presets that Home Assistant keeps for this light.
pub fn save_preset(shared: &Arc<Shared>, settings: Settings, light: String, preset: Value) {
    let shared = shared.clone();
    thread::spawn(move || {
        let save = || -> Result<(), String> {
            let client = Client::new(&settings.home_assistant_url, &settings.home_assistant_token)?;
            let mut session = Session::open(&client).map_err(|error| error.to_string())?;
            // Someone may have changed the list elsewhere just now.
            let known = fetch_light_options(&mut session, &[&light])?.remove(&light);
            let mut options = known.ok_or("Home Assistant cannot keep presets for this light.")?;
            let mut list = presets::list(Some(&options), shared.model().states.get(&light).unwrap_or(&Value::Null));
            if list.contains(&preset) {
                return Ok(());
            }
            list.push(preset);
            // This replaces all options for lights, so the others have to be in it.
            options[presets::LIST] = list.into();
            let update = json!({"type": "config/entity_registry/update", "entity_id": light, "options_domain": presets::DOMAIN, "options": options});
            session.call(update)?.map_err(|error| if error == "Unauthorized" { "Only an administrator's access token can save presets.".into() } else { error })?;
            log::info!("Saved a preset for {light}");
            shared.model().light_options.insert(light.clone(), options);
            Ok(())
        };
        if let Err(error) = save() {
            log::error!("Could not save the preset: {error}");
            shared.notify("The preset was not saved".into(), error, "rosebud", String::new());
        }
        shared.refresh();
    });
}

/// Home Assistant's own rules for which icon an entity gets.
fn fetch_icons(session: &mut Session) -> Result<IconRules, String> {
    let mut resources = |category: &str| -> Result<Value, String> {
        Ok(match session.call(json!({"type": "frontend/get_icons", "category": category}))? {
            Ok(mut icons) => icons["resources"].take(),
            Err(error) => {
                log::warn!("Could not fetch the {category} icons: {error}");
                Value::Null
            }
        })
    };
    let (by_class, by_integration) = (resources("entity_component")?, resources("entity")?);
    let translations = match session.call(json!({"type": "config/entity_registry/list_for_display"}))? {
        Ok(registry) => registry["entities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| Some((entry["ei"].as_str()?.to_owned(), (entry["pl"].as_str()?.to_owned(), entry["tk"].as_str()?.to_owned()))))
            .collect(),
        Err(error) => {
            log::warn!("Could not fetch the entity list: {error}");
            Default::default()
        }
    };
    Ok(IconRules { by_class, by_integration, translations })
}

/// Returns the id that notifications carry.
fn open_companion(shared: &Shared, session: &mut Session, client: &Client, settings: &Settings) -> Result<Option<u64>, String> {
    let (channel, shown) = match companion::open_channel(session, client, &settings.device_name)? {
        Ok(id) => (Some(id), companion::action(&settings.device_name)),
        Err(error) => (None, error),
    };
    let mut model = shared.model();
    if model.notify_action != shown {
        match channel {
            Some(_) => log::info!("Receiving notifications for {shown}"),
            None => log::warn!("No notifications: {shown}"),
        }
        model.notify_action = shown;
    }
    Ok(channel)
}

/// Returns the id that Browser Mod's events carry.
fn connect_browser_mod(session: &mut Session, browser_id: &str) -> Result<Option<u64>, String> {
    let id = session.next_id();
    if let Err(error) = session.call(json!({"type": "browser_mod/connect", "browserID": browser_id}))? {
        log::warn!("Browser Mod is not available: {error}");
        return Ok(None);
    }
    // Browser Mod does not answer this one.
    session.send(json!({"type": "browser_mod/register", "browserID": browser_id}))?;
    Ok(Some(id))
}

fn update_clock(client: &Client) {
    match client.server_time() {
        Ok(time) => clock::set_reference(time),
        Err(error) => log::warn!("{error}"),
    }
}

fn refresh_calendars(shared: &Arc<Shared>, generation: u64, client: &Client, calendars: Vec<String>) {
    let (shared, client) = (shared.clone(), client.clone());
    thread::spawn(move || {
        let today = clock::now().date_naive();
        let events = client.calendar_events(&calendars, today, 7);
        if !shared.is_current(generation) {
            return;
        }
        shared.model().events.extend(events);
        shared.refresh();
        let month = shared.model().planner.month_to_fetch(today, true);
        if let Some(month) = month {
            fetch_month(&shared, generation, Some(&client), month, &calendars);
        }
    });
}

/// Fetches the month that the full-screen calendar shows, unless it is there already.
pub fn fetch_shown_month(shared: &Arc<Shared>, settings: Settings) {
    let generation = shared.generation.load(Ordering::Acquire);
    let (month, calendars) = {
        let mut model = shared.model();
        // Connecting fetches it too.
        if model.connection != Connection::Connected {
            return;
        }
        let Some(month) = model.planner.month_to_fetch(clock::now().date_naive(), false) else { return };
        (month, model.calendars())
    };
    let shared = shared.clone();
    thread::spawn(move || {
        let client = Client::new(&settings.home_assistant_url, &settings.home_assistant_token);
        if let Err(error) = &client {
            log::error!("{error}");
        }
        fetch_month(&shared, generation, client.ok().as_ref(), month, &calendars);
    });
}

fn fetch_month(shared: &Arc<Shared>, generation: u64, client: Option<&Client>, month: NaiveDate, calendars: &[String]) {
    let (first, days) = month_range(month);
    let events = client.map(|client| client.calendar_events(calendars, first, days)).unwrap_or_default();
    let complete = client.is_some() && events.len() == calendars.len();
    if shared.is_current(generation) {
        shared.model().planner.fetched(month, events, complete);
        shared.refresh();
    }
}
