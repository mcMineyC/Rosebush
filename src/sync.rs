//! Keeps the model in step with Home Assistant from a background thread.
use crate::clock;
use crate::home_assistant::{Card, Client, Error, Session, parse_badges, parse_dashboard};
use crate::model::{Connection, IconRules, Model};
use crate::settings::Settings;
use crate::{Backend, MainWindow};
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const RETRY: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(70);
const CALENDARS_EVERY: Duration = Duration::from_secs(5 * 60);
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

    pub fn notify(&self, title: String, message: String, source: &'static str) {
        let _ = self.window.upgrade_in_event_loop(move |ui| ui.global::<Backend>().invoke_notify(title.into(), message.into(), source.into()));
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
    let states = session.call(json!({"type": "get_states"}))??;
    let (cards, badges) = fetch_cards(&mut session, &settings.dashboard_path)?;
    let icons = fetch_icons(&mut session)?;
    let mut dashboards = vec![("Overview".to_owned(), "lovelace".to_owned())];
    match session.call(json!({"type": "lovelace/dashboards/list"}))? {
        Ok(list) => dashboards.extend(list.as_array().into_iter().flatten().filter_map(|dashboard| {
            let path = dashboard["url_path"].as_str().filter(|path| *path != "lovelace")?;
            Some((dashboard["title"].as_str().unwrap_or(path).to_owned(), path.to_owned()))
        })),
        Err(error) => log::warn!("Could not list the dashboards: {error}"),
    }
    let browser_mod = if settings.browser_mod_enabled { connect_browser_mod(&mut session, &settings.browser_mod_browser_id)? } else { None };

    let calendars = {
        let mut model = shared.model();
        if !shared.is_current(generation) {
            return Ok(());
        }
        model.states = states.as_array().into_iter().flatten().filter_map(|state| Some((state["entity_id"].as_str()?.to_owned(), state.clone()))).collect();
        (model.cards, model.badges, model.icons) = (cards, badges, icons);
        model.dashboards = dashboards;
        model.connection = Connection::Connected;
        log::info!("Connected to Home Assistant: {} entities, {} dashboard cards", model.states.len(), model.cards.len());
        model.calendars()
    };
    shared.refresh();
    refresh_calendars(shared, generation, &client, calendars);

    session.poll_quickly(true)?;
    let (mut heard, mut pinged, mut calendars_at, mut clock_at) = (Instant::now(), Instant::now(), Instant::now(), Instant::now());
    while shared.is_current(generation) {
        if let Some(message) = session.next_message()? {
            heard = Instant::now();
            let event = &message["event"];
            if browser_mod.is_some() && message["id"].as_u64() == browser_mod {
                if let (Some("notification"), Some(text)) = (event["command"].as_str(), event["message"].as_str()) {
                    shared.notify("Browser Mod".into(), text.to_owned(), "browser_mod");
                }
            } else if event["event_type"] == "state_changed" {
                if apply_change(&mut shared.model(), &event["data"]) {
                    // A calendar changes state when an event starts, ends or is edited.
                    calendars_at = Instant::now().checked_sub(CALENDARS_EVERY).unwrap_or(calendars_at);
                }
                shared.refresh();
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
        Ok(config) => (parse_dashboard(&config), parse_badges(&config)),
        Err(error) => {
            // Home Assistant has no stored cards for a dashboard that it generates itself.
            log::warn!("No cards from this dashboard: {error}");
            Default::default()
        }
    })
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
        let events = client.calendar_events(&calendars);
        if shared.is_current(generation) {
            shared.model().events.extend(events);
            shared.refresh();
        }
    });
}
