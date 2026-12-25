//! Talks to Home Assistant: REST for actions, one websocket for live state.
use crate::clock;
use crate::visibility;
use chrono::{DateTime, Days, FixedOffset, NaiveDate, TimeDelta};
use rosebush_protocol::describe;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::thread;
use std::time::Duration;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

const TIMEOUT: Duration = Duration::from_secs(8);
/// How long `Session::next_event` waits before it reports that nothing happened.
const POLL: Duration = Duration::from_millis(500);

/// Where a card shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Place {
    #[default]
    HomeControl,
    /// The routines of the For you page.
    Routines,
    /// The top right of the For you page.
    ForYou,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub card_type: String,
    pub title: Option<String>,
    /// Counts the dashboard's sections, so cards of one section share a row of tiles.
    pub section: usize,
    pub section_title: Option<String>,
    pub entities: Vec<String>,
    pub config: Value,
    /// Decided by the label of its section, see `PLACES`.
    pub place: Place,
    /// Its own conditions and those of everything around it. All must hold.
    pub visibility: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalendarEvent {
    pub day: NaiveDate,
    /// The last day it covers.
    pub last_day: NaiveDate,
    /// `None` for all-day events.
    pub start: Option<DateTime<FixedOffset>>,
    pub end: Option<DateTime<FixedOffset>>,
    pub summary: String,
}

impl CalendarEvent {
    pub fn covers(&self, day: NaiveDate) -> bool {
        self.day <= day && day <= self.last_day
    }
}

#[derive(Debug)]
pub enum Error {
    /// The token was refused. Retrying could get this address banned.
    Rejected,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected => formatter.write_str("Home Assistant refused the access token"),
            Self::Other(message) => formatter.write_str(message),
        }
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

const FLOW_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub struct Client {
    base_url: String,
    token: String,
    http: reqwest::blocking::Client,
}

impl Client {
    pub fn new(base_url: &str, token: &str) -> Result<Self, String> {
        let base_url = base_url.trim().trim_end_matches('/');
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            return Err("The address must start with http:// or https://".into());
        }
        let http = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(describe)?;
        Ok(Self { base_url: base_url.to_owned(), token: token.trim().to_owned(), http })
    }

    pub fn test_connection(&self) -> Result<(), String> {
        let response = self
            .http
            .get(format!("{}/api/", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|error| format!("Could not reach Home Assistant: {}", describe(error)))?;
        match response.status() {
            status if status.is_success() => Ok(()),
            reqwest::StatusCode::UNAUTHORIZED => Err(Error::Rejected.to_string()),
            status => Err(format!("Home Assistant returned HTTP {status}")),
        }
    }

    pub fn call_service(&self, domain: &str, service: &str, data: &Value) -> Result<(), String> {
        self.http
            .post(format!("{}/api/services/{domain}/{service}", self.base_url))
            .bearer_auth(&self.token)
            .json(data)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|error| format!("{domain}.{service} failed: {}", describe(error)))?;
        Ok(())
    }

    /// Registers this display like a phone with Home Assistant's app. Returns the webhook id, which works like a password.
    pub fn register_app(&self, device_id: &str, name: &str) -> Result<String, String> {
        let app = json!({
            "device_id": device_id, "app_id": "rosebush", "app_name": "Rosebush", "app_version": env!("CARGO_PKG_VERSION"),
            "device_name": name, "manufacturer": "Rosebush", "model": "Smart display", "os_name": std::env::consts::OS,
            // Home Assistant calls this optional, but fails to set up a display without it.
            "os_version": env!("CARGO_PKG_VERSION"),
            "supports_encryption": false, "app_data": {"push_websocket_channel": true},
        });
        let answer: Value = self
            .http
            .post(format!("{}/api/mobile_app/registrations", self.base_url))
            .bearer_auth(&self.token)
            .json(&app)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::json)
            .map_err(|error| format!("Could not register for notifications: {}", describe(error)))?;
        answer["webhook_id"].as_str().map(str::to_owned).ok_or_else(|| "Home Assistant did not finish the registration".into())
    }

    /// Adds an ESPHome device the way the dialog in Home Assistant does, or tells it the new address of one that it has.
    /// Needs an administrator's token.
    pub fn add_esphome_device(&self, host: &str, port: u16, key: &str) -> Result<(), String> {
        let flows = format!("{}/api/config/config_entries/flow", self.base_url);
        let mut step = self.post_flow(&flows, &json!({"handler": "esphome", "show_advanced_options": false}))?;
        let flow = format!("{flows}/{}", step["flow_id"].as_str().ok_or("Home Assistant did not start the setup")?);
        // The device's address, then its key; a few more tries than needed, never endless.
        for _ in 0..4 {
            let answer = match (step["type"].as_str().unwrap_or_default(), step["step_id"].as_str().unwrap_or_default()) {
                ("create_entry", _) => return Ok(()),
                ("abort", _) => {
                    return match step["reason"].as_str().unwrap_or_default() {
                        "already_configured" | "already_configured_updates" => Ok(()),
                        reason => Err(format!("Home Assistant stopped the setup: {reason}")),
                    };
                }
                ("form", _) if step["errors"].as_object().is_some_and(|errors| !errors.is_empty()) => break,
                ("form", "user") => json!({"host": host, "port": port}),
                ("form", "encryption_key") => json!({"noise_psk": key}),
                ("form", "discovery_confirm") => json!({}),
                _ => break,
            };
            step = self.post_flow(&flow, &answer)?;
        }
        let _ = self.http.delete(&flow).bearer_auth(&self.token).send();
        let reason = step["errors"]["base"].as_str().or(step["step_id"].as_str()).unwrap_or("unknown answer");
        Err(format!("Home Assistant could not add this display at {host}: {reason}"))
    }

    fn post_flow(&self, url: &str, data: &Value) -> Result<Value, String> {
        // Home Assistant connects to the device before it answers.
        let response = self.http.post(url).bearer_auth(&self.token).timeout(FLOW_TIMEOUT).json(data).send();
        let response = response.map_err(|error| format!("Could not reach Home Assistant: {}", describe(error)))?;
        match response.status() {
            status if status.is_success() => response.json().map_err(describe),
            reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => Err("This needs the access token of an administrator".into()),
            status => Err(format!("Home Assistant returned HTTP {status}")),
        }
    }

    /// This device's address as seen on the way to Home Assistant.
    pub fn own_address(&self) -> Result<String, String> {
        let url = reqwest::Url::parse(&self.base_url).map_err(|error| error.to_string())?;
        let address = url.socket_addrs(|| None).map_err(|error| error.to_string())?.into_iter().next().ok_or("Home Assistant has no address")?;
        let stream = std::net::TcpStream::connect_timeout(&address, TIMEOUT).map_err(|error| format!("Could not reach Home Assistant: {error}"))?;
        Ok(stream.local_addr().map_err(|error| error.to_string())?.ip().to_string())
    }

    pub fn server_time(&self) -> Result<DateTime<FixedOffset>, String> {
        let text = self
            .http
            .post(format!("{}/api/template", self.base_url))
            .bearer_auth(&self.token)
            .json(&json!({"template": "{{ now().isoformat() }}"}))
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text)
            .map_err(|error| format!("Could not fetch the time: {}", describe(error)))?;
        DateTime::parse_from_rfc3339(text.trim()).map_err(|error| format!("Home Assistant returned an invalid time: {error}"))
    }

    /// Fetches album art. The path from Home Assistant carries its own access
    /// key, and the picture may live on another server, so no token is sent.
    pub fn image(&self, path: &str) -> Result<Vec<u8>, String> {
        let url = if path.starts_with('/') { format!("{}{path}", self.base_url) } else { path.to_owned() };
        self.http
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::bytes)
            .map(|bytes| bytes.to_vec())
            .map_err(|error| format!("Could not fetch album art: {}", describe(error)))
    }

    /// Events from the start of `first` for so many days. Calendars that fail are logged and skipped.
    pub fn calendar_events(&self, calendars: &[String], first: NaiveDate, days: u64) -> HashMap<String, Vec<CalendarEvent>> {
        let start = first.and_hms_opt(0, 0, 0).unwrap().and_local_timezone(*clock::now().offset()).unwrap();
        let end = (start + Days::new(days)).to_rfc3339();
        let start = start.to_rfc3339();
        thread::scope(|scope| {
            let requests: Vec<_> = calendars
                .iter()
                .map(|calendar| {
                    let query = [("start", &start), ("end", &end)];
                    scope.spawn(move || {
                        self.http
                            .get(format!("{}/api/calendars/{calendar}", self.base_url))
                            .bearer_auth(&self.token)
                            .query(&query)
                            .send()
                            .and_then(reqwest::blocking::Response::error_for_status)
                            .and_then(reqwest::blocking::Response::json::<Vec<Value>>)
                    })
                })
                .collect();
            let mut events = HashMap::new();
            for (calendar, request) in calendars.iter().zip(requests) {
                match request.join().expect("calendar thread panicked") {
                    Ok(response) => {
                        events.insert(calendar.clone(), response.iter().filter_map(parse_event).collect());
                    }
                    Err(error) => log::warn!("Could not fetch {calendar}: {}", describe(error)),
                }
            }
            events
        })
    }
}

fn parse_event(event: &Value) -> Option<CalendarEvent> {
    // Home Assistant gives times in its own zone, so they need no conversion.
    let time = |end: &str| {
        event.pointer(&format!("/{end}/dateTime")).and_then(Value::as_str).and_then(|text| DateTime::parse_from_rfc3339(text).ok())
    };
    let start = time("start");
    let day = match start {
        Some(start) => start.date_naive(),
        None => event.pointer("/start/date")?.as_str()?.parse().ok()?,
    };
    let end = time("end");
    // Ends are exclusive: an event until midnight does not reach into the next day.
    let last_day = match end {
        Some(end) => (end - TimeDelta::seconds(1)).date_naive(),
        None => event.pointer("/end/date").and_then(Value::as_str).and_then(|day| day.parse::<NaiveDate>().ok()).and_then(|day| day.pred_opt()).unwrap_or(day),
    };
    Some(CalendarEvent { day, last_day: last_day.max(day), start, end, summary: event.get("summary")?.as_str()?.to_owned() })
}

/// An authenticated websocket.
pub struct Session {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    last_id: u64,
    waiting: VecDeque<Value>,
}

impl Session {
    pub fn open(client: &Client) -> Result<Self, Error> {
        let mut url = reqwest::Url::parse(&client.base_url).map_err(|error| error.to_string())?;
        let host = url.host_str().ok_or_else(|| "The address has no host name".to_owned())?;
        let address = (host.trim_matches(['[', ']']), url.port_or_known_default().unwrap_or(8123));
        let mut stream = Err("Could not find Home Assistant: no address".to_owned());
        for address in address.to_socket_addrs().map_err(|error| format!("Could not find Home Assistant: {error}"))? {
            stream = TcpStream::connect_timeout(&address, TIMEOUT).map_err(|error| format!("Could not reach Home Assistant: {error}"));
            if stream.is_ok() {
                break;
            }
        }
        let stream = stream?;
        let configured = stream.set_read_timeout(Some(TIMEOUT)).and_then(|()| stream.set_write_timeout(Some(TIMEOUT)));
        configured.map_err(|error| error.to_string())?;

        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|()| "Could not build the websocket address".to_owned())?;
        url.set_path(&format!("{}/api/websocket", url.path().trim_end_matches('/')));
        let (socket, _) = tungstenite::client_tls(url.as_str(), stream).map_err(|error| format!("Could not open the websocket: {error}"))?;

        let mut session = Self { socket, last_id: 0, waiting: VecDeque::new() };
        session.expect("auth_required")?;
        session.write(&json!({"type": "auth", "access_token": client.token}))?;
        session.expect("auth_ok")?;
        Ok(session)
    }

    fn expect(&mut self, kind: &str) -> Result<(), Error> {
        let message = self.read()?.ok_or_else(|| "Home Assistant did not answer".to_owned())?;
        match message["type"].as_str() {
            Some(found) if found == kind => Ok(()),
            Some("auth_invalid") => Err(Error::Rejected),
            _ => Err(Error::Other("Home Assistant sent an unexpected answer".into())),
        }
    }

    fn write(&mut self, message: &Value) -> Result<(), String> {
        self.socket.send(Message::text(message.to_string())).map_err(|error| format!("Home Assistant connection lost: {error}"))
    }

    /// The next message, or `None` when the read timeout passes first.
    fn read(&mut self) -> Result<Option<Value>, String> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(&text).map(Some).map_err(|error| format!("Home Assistant sent invalid data: {error}"));
                }
                Ok(Message::Close(_)) => return Err("Home Assistant closed the connection".into()),
                Ok(_) => {}
                Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(error) => return Err(format!("Home Assistant connection lost: {error}")),
            }
        }
    }

    /// The id of the next command.
    pub fn next_id(&self) -> u64 {
        self.last_id + 1
    }

    /// Sends a command without waiting. Returns its id.
    pub fn send(&mut self, mut command: Value) -> Result<u64, String> {
        self.last_id += 1;
        command["id"] = self.last_id.into();
        self.write(&command)?;
        Ok(self.last_id)
    }

    /// Sends a command and waits for its result. Events that arrive meanwhile are kept for `next_event`.
    /// The inner error is Home Assistant's own refusal; the connection is still good.
    pub fn call(&mut self, command: Value) -> Result<Result<Value, String>, String> {
        let id = self.send(command)?;
        loop {
            let mut message = self.read()?.ok_or_else(|| "Home Assistant did not answer in time".to_owned())?;
            if message["type"] != "result" || message["id"] != id {
                self.waiting.push_back(message);
            } else if message["success"] == true {
                return Ok(Ok(message["result"].take()));
            } else {
                return Ok(Err(message.pointer("/error/message").and_then(Value::as_str).unwrap_or("Request refused").to_owned()));
            }
        }
    }

    /// Reads shorter than usual from now on, so the caller can do other work between messages.
    pub fn poll_quickly(&mut self, quickly: bool) -> Result<(), String> {
        let timeout = Some(if quickly { POLL } else { TIMEOUT });
        match self.socket.get_mut() {
            MaybeTlsStream::Plain(stream) => stream.set_read_timeout(timeout),
            MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(timeout),
            _ => Ok(()),
        }
        .map_err(|error| error.to_string())
    }

    /// The next message of any kind, or `None` after a short wait.
    pub fn next_message(&mut self) -> Result<Option<Value>, String> {
        match self.waiting.pop_front() {
            Some(message) => Ok(Some(message)),
            None => self.read(),
        }
    }
}

/// The badges at the top of the dashboard's views.
pub fn parse_badges(config: &Value) -> Vec<Value> {
    let views = config["views"].as_array().into_iter().flatten();
    let badges = views.flat_map(|view| view["badges"].as_array().into_iter().flatten());
    // Older dashboards list plain entity names, which show their name as well.
    badges.map(|badge| if badge.is_string() { json!({"entity": badge, "show_name": true}) } else { badge.clone() }).filter(|badge| badge["entity"].is_string()).collect()
}

/// The titles or headings of sections that show on the For you page instead of Home control.
const PLACES: [(&str, Place); 2] = [("Routines", Place::Routines), ("For you", Place::ForYou)];

pub fn parse_dashboard(config: &Value) -> Vec<Card> {
    let mut cards = Vec::new();
    let mut section = 0;
    for view in config["views"].as_array().into_iter().flatten() {
        let view_title = view["title"].as_str();
        if let Some(sections) = view["sections"].as_array() {
            for (index, config) in sections.iter().enumerate() {
                let title = config["title"].as_str().or(if index == 0 { view_title } else { None });
                let first = cards.len();
                collect_cards(config, section, title, &[], &mut cards);
                let place = |text: &Value| PLACES.iter().find(|(label, _)| text.as_str().is_some_and(|text| text.trim().eq_ignore_ascii_case(label))).map(|(_, place)| *place);
                let heading = |card: &Card| if card.card_type == "heading" { place(&card.config["heading"]) } else { None };
                if let Some(place) = place(&config["title"]).or_else(|| cards[first..].iter().find_map(heading)) {
                    cards[first..].iter_mut().for_each(|card| card.place = place);
                }
                section += 1;
            }
        }
        if view["cards"].is_array() {
            let mut view = view.clone();
            view["sections"] = Value::Null;
            collect_cards(&view, section, view_title, &[], &mut cards);
            section += 1;
        }
    }
    cards
}

fn collect_cards(config: &Value, section: usize, title: Option<&str>, around: &[Value], cards: &mut Vec<Card>) {
    let mut visibility = around.to_vec();
    visibility.extend(visibility::items(&config["visibility"]).cloned());
    if config["type"] == "conditional" {
        visibility.extend(visibility::items(&config["conditions"]).cloned());
    }
    let children = config["cards"].as_array().into_iter().flatten().chain(config.get("card"));
    for child in children {
        if !is_layout_card(child) {
            let mut card = card_from_config(child, section, title);
            card.visibility = visibility.clone();
            card.visibility.extend(visibility::items(&child["visibility"]).cloned());
            cards.push(card);
        }
        collect_cards(child, section, title, &visibility, cards);
    }
}

fn is_layout_card(config: &Value) -> bool {
    matches!(config["type"].as_str(), Some("grid" | "vertical-stack" | "horizontal-stack" | "conditional"))
}

fn card_from_config(config: &Value, section: usize, section_title: Option<&str>) -> Card {
    let mut entities: Vec<String> = config["entity"].as_str().map(str::to_owned).into_iter().collect();
    for value in config["entities"].as_array().into_iter().flatten() {
        entities.extend(value.as_str().or_else(|| value["entity"].as_str()).map(str::to_owned));
    }
    Card {
        card_type: config["type"].as_str().unwrap_or("unknown").to_owned(),
        title: config["title"].as_str().or_else(|| config["name"].as_str()).map(str::to_owned),
        section,
        section_title: section_title.map(str::to_owned),
        entities,
        config: config.clone(),
        place: Place::default(),
        visibility: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dashboard_metadata_and_card_entities() {
        let cards = parse_dashboard(&json!({"title": "House", "views": [{"title": "Main", "cards": [
            {"type": "entities", "title": "Lights", "entities": ["light.bedroom", {"entity": "light.desk"}]}
        ]}]}));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card_type, "entities");
        assert_eq!(cards[0].title.as_deref(), Some("Lights"));
        assert_eq!(cards[0].section_title.as_deref(), Some("Main"));
        assert_eq!(cards[0].entities, ["light.bedroom", "light.desk"]);
    }

    #[test]
    fn parses_sections_and_nested_stack_cards() {
        let cards = parse_dashboard(&json!({"views": [{"type": "sections", "sections": [
            {"cards": [{"type": "vertical-stack", "cards": [
                {"type": "light", "entity": "light.bedroom"},
                {"type": "conditional", "card": {"type": "entities", "entities": ["sensor.temperature"]}},
            ]}]},
            {"cards": [{"type": "tile", "entity": "switch.fan"}]},
        ]}]}));
        let found: Vec<_> = cards.iter().map(|card| (card.section, card.entities[0].as_str())).collect();
        assert_eq!(found, [(0, "light.bedroom"), (0, "sensor.temperature"), (1, "switch.fan")]);
    }

    #[test]
    fn labelled_sections_are_marked_and_conditions_add_up() {
        let state = |entity: &str| json!({"condition": "state", "entity": entity, "state": "on"});
        let script = |name: &str| json!({"type": "tile", "entity": format!("script.{name}"), "visibility": [state(name)]});
        let cards = parse_dashboard(&json!({"views": [{"sections": [
            {"cards": [{"type": "heading", "heading": "Lights"}, {"type": "tile", "entity": "light.a"}]},
            {"visibility": [state("section")], "cards": [
                {"type": "heading", "heading": " routines "},
                script("morning"),
                {"type": "conditional", "conditions": [{"entity": "old", "state": "on"}], "card": script("night")},
            ]},
            {"title": "Routines", "cards": [script("titled")]},
            {"cards": [{"type": "heading", "heading": "For You"}, {"type": "tile", "entity": "light.b"}]},
        ]}]}));
        let routines: Vec<_> = cards.iter().filter(|card| card.place == Place::Routines && card.card_type != "heading").map(|card| {
            let conditions: Vec<_> = card.visibility.iter().map(|condition| condition["entity"].as_str().unwrap()).collect();
            (card.entities[0].as_str(), conditions)
        }).collect();
        assert_eq!(routines, [("script.morning", vec!["section", "morning"]), ("script.night", vec!["section", "old", "night"]), ("script.titled", vec!["titled"])]);
        assert!(cards.iter().take(2).all(|card| card.place == Place::HomeControl));
        assert_eq!(cards.last().map(|card| (card.entities[0].as_str(), card.place)), Some(("light.b", Place::ForYou)));
    }

    #[test]
    fn parses_timed_and_all_day_events() {
        let timed = parse_event(&json!({"summary": "Dentist", "start": {"dateTime": "2026-12-21T23:30:00-08:00"}, "end": {"dateTime": "2026-12-22T00:30:00-08:00"}})).unwrap();
        assert_eq!(timed.day.to_string(), "2026-12-21");
        let all_day = parse_event(&json!({"summary": "Holiday", "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}})).unwrap();
        assert_eq!((all_day.day.to_string().as_str(), all_day.start), ("2026-12-25", None));
        assert_eq!(all_day.last_day, all_day.day);
        assert_eq!(timed.last_day.to_string(), "2026-12-22");
        let late = parse_event(&json!({"summary": "Party", "start": {"dateTime": "2026-12-21T20:00:00-08:00"}, "end": {"dateTime": "2026-12-22T00:00:00-08:00"}})).unwrap();
        assert_eq!(late.last_day, late.day);
    }
}
