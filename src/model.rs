//! What the app knows about the home, and how that becomes what the screen shows.
//! Nothing here touches the window or the network.
use crate::home_assistant::{CalendarEvent, Card, Place};
use crate::icons::{self, Icon};
use crate::presets;
use crate::planner::{Page, Planner};
use crate::settings::Settings;
use crate::visibility::{Surroundings, items};
use chrono::{DateTime, Days, FixedOffset, NaiveDate, NaiveTime, Timelike};
use rosebush_protocol::PlaybackState;
use serde_json::Value;
use std::collections::HashMap;


/// Sizes on the Home control page. Two rows of tiles, each in its group, fill the screen.
const PAGE_WIDTH: f32 = 872.;
const COLUMNS: usize = 4;
const TILE: f32 = 192.;
/// Between tiles of a group, and around them.
const GAP: f32 = 8.;
const PADDING: f32 = 8.;
const GROUP_GAP: f32 = 12.;
const HEADING: f32 = 40.;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Connection {
    #[default]
    NotSetUp,
    Connecting,
    Connected,
    Failed(String),
}

/// Home Assistant's rules for the icons of entities that do not set one.
#[derive(Default)]
pub struct IconRules {
    /// By domain, then device class.
    pub by_class: Value,
    /// By integration, domain, then translation key.
    pub by_integration: Value,
    /// Integration and translation key of each entity that has one.
    pub translations: HashMap<String, (String, String)>,
}

#[derive(Default)]
pub struct Model {
    pub connection: Connection,
    pub states: HashMap<String, Value>,
    pub cards: Vec<Card>,
    pub badges: Vec<Value>,
    pub icons: IconRules,
    /// Title and path.
    pub dashboards: Vec<(String, String)>,
    pub events: HashMap<String, Vec<CalendarEvent>>,
    pub planner: Planner,
    /// The action that sends notifications to this display, or why there is none.
    pub notify_action: String,
    /// The registry's options for each light that Home Assistant can keep any for. Colour presets are among them.
    pub light_options: HashMap<String, Value>,
    /// The entities that choose the assistant of a voice satellite, by the hardware address of its device in lower case.
    pub assistants: HashMap<String, String>,
    /// The id of the user whose token this is.
    pub user: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Light {
    pub entity: String,
    pub name: String,
    pub available: bool,
    pub on: bool,
    pub level: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Climate {
    pub entity: String,
    pub available: bool,
    pub target: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub entity: String,
    pub available: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub playlist: String,
    pub room: String,
    pub length: f32,
    pub position: f32,
    pub volume: f32,
    pub picture: String,
}

impl Media {
    /// What this display itself plays through Sendspin, if that is what the screen should show:
    /// when it plays, or is paused while the player in Home Assistant (`home`) does not play either.
    pub fn from_sendspin(state: &PlaybackState, room: &str, volume: u8, home: &Media, now: DateTime<FixedOffset>) -> Option<Self> {
        if !(state.playing || state.has_track() && !home.playing) {
            return None;
        }
        Some(Self {
            entity: String::new(),
            available: true,
            playing: state.playing,
            title: if state.title.is_empty() { "Music".into() } else { state.title.clone() },
            artist: [state.artist.as_str(), state.album.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
            playlist: state.server.to_uppercase(),
            room: room.into(),
            length: state.length as f32,
            position: state.position_at(now.timestamp_millis()) as f32,
            volume: volume.into(),
            // Home Assistant often knows the same track, with its cover.
            picture: if home.title == state.title { home.picture.clone() } else { String::new() },
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Agenda {
    pub weather: String,
    pub sunny: bool,
    pub alarm: String,
    pub next_time: String,
    pub next_title: String,
    pub next_detail: String,
    pub glance: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    /// "slider", "climate", "tile" or "calendar".
    pub kind: &'static str,
    /// How many columns it takes. 0 for the lower half of a pair, which goes below the tile before it.
    pub span: usize,
    /// From a `custom:material-slider-card`.
    pub slider_card: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub entity: String,
    pub title: String,
    pub status: String,
    pub icon: Option<Icon>,
    pub on: bool,
    pub level: f32,
    pub clickable: bool,
    pub target: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub days: Vec<Day>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day {
    pub title: String,
    pub weekday: String,
    pub number: String,
    pub month: String,
    pub events: Vec<DayEvent>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DayEvent {
    pub title: String,
    pub detail: String,
    /// Which of the card's calendars it belongs to; decides the colour.
    pub calendar: i32,
    pub over: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Badge {
    pub icon: Option<Icon>,
    pub text: String,
    pub on: bool,
}

/// One card of the dashboard's "Routines" section.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Routine {
    /// Empty if the card only names a service.
    pub entity: String,
    pub title: String,
    pub status: String,
    pub icon: Option<Icon>,
    pub clickable: bool,
    /// Ask before running it.
    pub confirm: bool,
    pub domain: String,
    pub service: String,
    pub data: Value,
}

/// The background behind the tiles of one section.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heading {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub groups: Vec<Group>,
    pub headings: Vec<Heading>,
    pub tiles: Vec<Tile>,
    pub height: f32,
}

#[derive(Default)]
struct Block {
    title: Option<String>,
    tiles: Vec<Tile>,
}

/// Everything the screen shows, ready to copy into the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub light: Light,
    pub climate: Climate,
    pub media: Media,
    pub agenda: Agenda,
    /// At the top right of the For you page. Without any, `light` and `climate` show there.
    pub favourites: Vec<Tile>,
    pub routines: Vec<Routine>,
    pub badges: Vec<Badge>,
    pub layout: Layout,
    /// The full-screen calendar.
    pub page: Page,
}

fn domain(entity: &str) -> &str {
    entity.split('.').next().unwrap_or_default()
}

fn text(state: &Value) -> &str {
    state["state"].as_str().unwrap_or("unavailable")
}

fn is_available(state: &Value) -> bool {
    !matches!(text(state), "unavailable" | "unknown")
}

fn attribute<'a>(state: &'a Value, name: &str) -> &'a Value {
    &state["attributes"][name]
}

fn name(entity: &str, state: &Value) -> String {
    match attribute(state, "friendly_name").as_str() {
        Some(name) => name.to_owned(),
        None => entity.split_once('.').map_or(entity, |(_, name)| name).replace('_', " "),
    }
}

fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

pub fn format_time(time: NaiveTime, use_24_hour: bool) -> String {
    time.format(if use_24_hour { "%-H:%M" } else { "%-I:%M %p" }).to_string()
}

impl Model {
    fn state(&self, entity: &str) -> &Value {
        self.states.get(entity).unwrap_or(&Value::Null)
    }

    fn all(&self, wanted: &str) -> Vec<&String> {
        let mut found: Vec<_> = self.states.keys().filter(|entity| domain(entity) == wanted).collect();
        found.sort();
        found
    }

    fn on_dashboard(&self) -> impl Iterator<Item = &String> {
        self.cards.iter().filter(|card| card.place == Place::HomeControl).flat_map(|card| &card.entities).filter(|entity| self.states.contains_key(*entity))
    }

    /// The chosen entity, else the first one of its kind on the dashboard, else the first one anywhere.
    fn pick(&self, chosen: &str, wanted: &str) -> Option<&String> {
        if !chosen.is_empty() {
            return self.states.get_key_value(chosen).map(|(entity, _)| entity);
        }
        self.on_dashboard().find(|entity| domain(entity) == wanted).or_else(|| self.all(wanted).into_iter().next())
    }

    /// Calendars on the dashboard, or all calendars if it shows none.
    pub fn calendars(&self) -> Vec<String> {
        let mut found: Vec<_> = self.on_dashboard().filter(|entity| domain(entity) == "calendar").cloned().collect();
        found.sort();
        found.dedup();
        if found.is_empty() { self.all("calendar").into_iter().cloned().collect() } else { found }
    }

    pub fn view(&self, settings: &Settings, now: DateTime<FixedOffset>) -> View {
        let chosen = &settings.entities;
        View {
            light: self.pick(&chosen.light, "light").map(|entity| self.light(entity)).unwrap_or(Light { name: "Lights".into(), ..Default::default() }),
            climate: self.climate(&chosen.climate),
            media: self.media(&chosen.media_player, now),
            agenda: self.agenda(settings, now),
            favourites: self.favourites(settings.use_24_hour_mode, now),
            routines: self.routines(settings.use_24_hour_mode, now),
            badges: self.badges(settings.use_24_hour_mode, now),
            layout: self.layout(settings.use_24_hour_mode, now),
            page: self.calendar_page(settings.use_24_hour_mode, settings.week_starts_on_monday, now),
        }
    }

    pub fn light(&self, entity: &str) -> Light {
        let state = self.state(entity);
        let on = text(state) == "on";
        Light {
            entity: entity.to_owned(),
            name: name(entity, state),
            available: is_available(state),
            on,
            // A light that is on without a brightness can only be on or off.
            level: match attribute(state, "brightness").as_f64() {
                Some(brightness) => (brightness / 255. * 100.).round().max(1.) as f32,
                None => if on { 100. } else { 0. },
            },
        }
    }

    /// The colour presets of a light.
    pub fn presets(&self, entity: &str) -> Vec<Value> {
        presets::list(self.light_options.get(entity), self.state(entity))
    }

    fn climate(&self, chosen: &str) -> Climate {
        let Some(entity) = self.pick(chosen, "climate") else {
            return Climate { status: "Not set up".into(), ..Default::default() };
        };
        let state = self.state(entity);
        let target = attribute(state, "temperature").as_f64();
        let current = attribute(state, "current_temperature").as_f64();
        let limit = |name, fallback| attribute(state, name).as_f64().unwrap_or(fallback).round() as i32;
        let status = match (attribute(state, "hvac_action").as_str(), text(state)) {
            (_, "unavailable" | "unknown") => "Unavailable".to_owned(),
            (_, "off") => "Off".to_owned(),
            (Some("idle"), _) => "Holding".to_owned(),
            (Some(action), _) => capitalised(action),
            (None, mode) => match (target, current) {
                (Some(target), Some(current)) if mode == "heat" && target > current => "Heating".to_owned(),
                (Some(target), Some(current)) if mode == "cool" && target < current => "Cooling".to_owned(),
                (Some(_), Some(_)) => "Holding".to_owned(),
                _ => capitalised(&mode.replace('_', " ")),
            },
        };
        Climate {
            entity: entity.clone(),
            available: is_available(state) && target.is_some(),
            target: target.unwrap_or_default().round() as i32,
            minimum: limit("min_temp", 7.),
            maximum: limit("max_temp", 35.),
            status,
        }
    }

    fn media(&self, chosen: &str, now: DateTime<FixedOffset>) -> Media {
        let players = self.all("media_player");
        let in_state = |wanted: &str| players.iter().copied().find(|entity| text(self.state(entity)) == wanted);
        let picked = if chosen.is_empty() { in_state("playing").or_else(|| in_state("paused")) } else { None };
        let Some(entity) = picked.or_else(|| self.pick(chosen, "media_player")) else {
            return Media { title: "Nothing playing".into(), ..Default::default() };
        };
        let state = self.state(entity);
        let get = |name| attribute(state, name).as_str().unwrap_or_default().to_owned();
        let number = |name| attribute(state, name).as_f64();
        let playing = text(state) == "playing";
        let length = number("media_duration").unwrap_or_default() as f32;
        let mut position = number("media_position").unwrap_or_default();
        if let (true, Ok(updated)) = (playing, DateTime::parse_from_rfc3339(&get("media_position_updated_at"))) {
            position += (now - updated).num_seconds().max(0) as f64;
        }
        let title = match get("media_title") {
            title if title.is_empty() => "Nothing playing".to_owned(),
            title => title,
        };
        let artist = [get("media_artist"), get("media_album_name")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        Media {
            entity: entity.clone(),
            available: is_available(state),
            playing,
            title,
            artist,
            playlist: [get("media_playlist"), get("source"), get("app_name")].into_iter().find(|part| !part.is_empty()).unwrap_or_default().to_uppercase(),
            room: name(entity, state),
            length,
            position: if length > 0. { (position as f32).min(length) } else { 0. },
            volume: (number("volume_level").unwrap_or_default() * 100.).round() as f32,
            picture: get("entity_picture"),
        }
    }

    fn agenda(&self, settings: &Settings, now: DateTime<FixedOffset>) -> Agenda {
        let use_24_hour = settings.use_24_hour_mode;
        let today = now.date_naive();
        let mut agenda = Agenda::default();
        if let Some(state) = self.pick(&settings.entities.weather, "weather").map(|entity| self.state(entity)).filter(|state| is_available(state)) {
            agenda.sunny = text(state) == "sunny";
            agenda.weather = weather(state);
        }

        let alarm = if settings.entities.alarm.is_empty() {
            self.all("sensor").into_iter().find(|entity| entity.ends_with("_next_alarm"))
        } else {
            self.pick(&settings.entities.alarm, "")
        };
        if let Some(alarm) = alarm.and_then(|entity| DateTime::parse_from_rfc3339(text(self.state(entity))).ok()) {
            let alarm = alarm.with_timezone(now.offset());
            if alarm > now {
                let time = format_time(alarm.time(), use_24_hour);
                // An alarm further off than a day needs its weekday to make sense.
                agenda.alarm = if alarm - now < chrono::TimeDelta::hours(24) { time } else { format!("{} {time}", alarm.format("%a")) };
            }
        }

        let mut events: Vec<_> = self.events.values().flatten().collect();
        events.sort_by_key(|event| (event.day, event.start));
        let mut coming = events.iter().filter_map(|event| Some((event, event.start?))).filter(|(_, start)| *start > now);
        match coming.next() {
            Some((event, start)) => {
                agenda.next_time = format_time(start.time(), use_24_hour);
                agenda.next_title = event.summary.clone();
                let length = event.end.map(|end| duration(end - start)).unwrap_or_default();
                agenda.next_detail = match relative_day(event.day, today) {
                    day if day == "Today" => length,
                    day => [day, length].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
                };
            }
            None => agenda.next_title = if self.connection == Connection::Connected { "Nothing coming up" } else { "Calendar unavailable" }.into(),
        }
        let all_day: Vec<_> = events.iter().filter(|event| event.start.is_none() && event.covers(today)).map(|event| event.summary.as_str()).collect();
        let left = events.iter().filter(|event| event.day == today && event.start.is_some_and(|start| start > now)).count();
        let count = match left {
            0 => "Nothing more today".to_owned(),
            1 => "1 more event today".to_owned(),
            left => format!("{left} more events today"),
        };
        agenda.glance = if all_day.is_empty() { count } else { format!("{} · {count}", all_day.join(", ")) };
        agenda
    }

    /// The card's own icon, else the entity's, else the one that Home Assistant's rules give.
    fn icon(&self, entity: &str, config: &Value) -> Option<Icon> {
        let state = self.state(entity);
        let rules = &self.icons;
        let by_integration = rules.translations.get(entity).map(|(platform, key)| &rules.by_integration[platform][domain(entity)][key]);
        let classes = &rules.by_class[domain(entity)];
        let by_class = attribute(state, "device_class").as_str().map(|class| &classes[class]).filter(|rule| !rule.is_null()).unwrap_or(&classes["_"]);
        let own = [config["icon"].as_str(), attribute(state, "icon").as_str()];
        let ruled = [by_integration, Some(by_class)].into_iter().flatten().map(|rule| rule_icon(rule, text(state)));
        own.into_iter().chain(ruled).flatten().find_map(icons::find).or_else(|| icons::find(icons::FALLBACK))
    }

    fn badges(&self, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Badge> {
        let known = self.badges.iter().filter_map(|config| Some((config, config["entity"].as_str()?))).filter(|(_, entity)| self.states.contains_key(*entity));
        known
            .map(|(config, entity)| {
                let tile = self.tile(entity, config, use_24_hour, now);
                let shows = |part: &str, usual| config[part].as_bool().unwrap_or(usual);
                let title = config["name"].as_str().map_or(tile.title, str::to_owned);
                let status = if tile.kind == "slider" { if tile.on { "On" } else { "Off" }.to_owned() } else { tile.status };
                let parts = [(shows("show_name", false), title), (shows("show_state", true), status)];
                Badge {
                    icon: tile.icon.filter(|_| shows("show_icon", true)),
                    text: parts.into_iter().filter(|(shown, text)| *shown && !text.is_empty()).map(|(_, text)| text).collect::<Vec<_>>().join(" · "),
                    on: tile.on,
                }
            })
            .collect()
    }

    /// The first two cards of the "For you" section whose conditions hold now. A card with several entities shows its first one.
    fn favourites(&self, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Tile> {
        let surroundings = Surroundings { states: &self.states, user: &self.user, now };
        let visible = self.cards.iter().filter(|card| card.place == Place::ForYou && card.config["disabled"] != true).filter(|card| surroundings.allow(&card.visibility, card.entities.first().map_or("", String::as_str)));
        // A calendar does not fit there, and has its own place below.
        visible.filter_map(|card| self.card_tiles(card, use_24_hour, now).into_iter().next()).filter(|tile| tile.kind != "calendar").take(2).collect()
    }

    /// The cards of the "Routines" section whose conditions hold now.
    fn routines(&self, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Routine> {
        let surroundings = Surroundings { states: &self.states, user: &self.user, now };
        let mut routines = Vec::new();
        for card in self.cards.iter().filter(|card| card.place == Place::Routines && card.config["disabled"] != true) {
            let tap = &card.config["tap_action"];
            let own = card.entities.first().map_or("", String::as_str);
            if !surroundings.allow(&card.visibility, own) {
                continue;
            }
            if let Some(mut routine) = tapped_service(tap) {
                if routine.entity.is_empty() {
                    routine.entity = own.to_owned();
                }
                routines.push(self.routine(routine, card, use_24_hour, now));
            } else {
                for entity in &card.entities {
                    let Some(service) = action(entity).filter(|_| tap["action"] != "none") else { continue };
                    let routine = Routine { entity: entity.clone(), domain: domain(entity).to_owned(), service: service.to_owned(), data: Value::Object(Default::default()), ..Default::default() };
                    routines.push(self.routine(routine, card, use_24_hour, now));
                }
            }
        }
        routines
    }

    /// Fills in what the card shows.
    fn routine(&self, routine: Routine, card: &Card, use_24_hour: bool, now: DateTime<FixedOffset>) -> Routine {
        let entity = &routine.entity;
        let state = self.state(entity);
        let tile = self.tile(entity, &card.config, use_24_hour, now);
        let confirmation = &card.config["tap_action"]["confirmation"];
        // Buttons and scenes have no useful state before their first use.
        let ready = entity.is_empty() || (!state.is_null() && text(state) != "unavailable");
        let last_run = match domain(entity) {
            "script" => attribute(state, "last_triggered").as_str(),
            "scene" | "button" | "input_button" => state["state"].as_str(),
            _ => None,
        };
        let last_run = last_run.and_then(|time| DateTime::parse_from_rfc3339(time).ok()).map(|time| time.with_timezone(now.offset())).filter(|time| time.date_naive() == now.date_naive());
        let status = match last_run {
            _ if !ready => "Unavailable".to_owned(),
            _ if domain(entity) == "script" && text(state) == "on" => "Running".to_owned(),
            Some(time) => format!("Ran {}", format_time(time.time(), use_24_hour)),
            None if entity.is_empty() || tile.status.is_empty() || matches!(domain(entity), "script" | "scene" | "button" | "input_button") => "Tap to run".to_owned(),
            None => tile.status.clone(),
        };
        let own_title = card.title.as_ref().filter(|_| card.entities.len() < 2);
        Routine {
            title: own_title.cloned().unwrap_or(if entity.is_empty() { format!("{}.{}", routine.domain, routine.service) } else { tile.title }),
            status,
            icon: tile.icon,
            clickable: ready,
            confirm: !confirmation.is_null() && confirmation != false,
            ..routine
        }
    }

    /// The dashboard's sections, each as blocks of tiles that may have a heading.
    fn sections(&self, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Vec<Block>> {
        let mut sections: Vec<Vec<Block>> = Vec::new();
        let mut current = None;
        for card in self.cards.iter().filter(|card| card.place == Place::HomeControl) {
            if current != Some(card.section) {
                current = Some(card.section);
                sections.push(vec![Block { title: card.section_title.clone(), tiles: Vec::new() }]);
            }
            let Some(blocks) = sections.last_mut() else { continue };
            if card.card_type == "heading" {
                blocks.push(Block { title: card.config["heading"].as_str().map(str::to_owned), tiles: Vec::new() });
                continue;
            }
            let tiles = self.card_tiles(card, use_24_hour, now);
            // A titled list of several entities is a group of its own.
            if tiles.len() > 1 && card.title.is_some() {
                blocks.push(Block { title: card.title.clone(), tiles });
                blocks.push(Block::default());
            } else if let Some(block) = blocks.last_mut() {
                block.tiles.extend(tiles);
            }
        }
        for blocks in &mut sections {
            pair_sliders(blocks);
            blocks.retain(|block| !block.tiles.is_empty());
        }
        sections.retain(|blocks| !blocks.is_empty());
        sections
    }

    /// Every section becomes a group. Neighbours that fit into four columns together share a row.
    fn layout(&self, use_24_hour: bool, now: DateTime<FixedOffset>) -> Layout {
        let mut layout = Layout::default();
        let mut row: Vec<(Vec<Block>, usize)> = Vec::new();
        for blocks in self.sections(use_24_hour, now) {
            let spans = blocks.iter().flat_map(|block| &block.tiles).map(|tile| tile.span).sum::<usize>();
            let columns = if blocks.len() == 1 { spans.min(COLUMNS) } else { COLUMNS };
            let used: usize = row.iter().map(|(_, columns)| columns).sum();
            // Tiles next to each other should line up, so headings have to match.
            let matches = row.first().is_none_or(|(first, _)| first[0].title.is_some() == blocks[0].title.is_some());
            if used + columns > COLUMNS || !matches {
                layout.add_row(std::mem::take(&mut row));
            }
            row.push((blocks, columns));
        }
        layout.add_row(row);
        layout
    }

    /// The events of one day in their order on the screen. Colours count through `calendars`.
    pub fn events_on<'a>(
        &self,
        day: NaiveDate,
        source: &'a HashMap<String, Vec<CalendarEvent>>,
        calendars: &[String],
        without_duplicates: bool,
        use_24_hour: bool,
        now: DateTime<FixedOffset>,
    ) -> Vec<(&'a CalendarEvent, DayEvent)> {
        let mut events: Vec<(usize, &CalendarEvent)> = Vec::new();
        for (index, entity) in calendars.iter().enumerate() {
            for event in source.get(entity).into_iter().flatten().filter(|event| event.covers(day)) {
                if !(without_duplicates && events.iter().any(|(_, other)| *other == event)) {
                    events.push((index, event));
                }
            }
        }
        // All-day events come first, as do those from earlier days.
        events.sort_by_key(|(_, event)| event.start.filter(|_| event.day == day));
        let describe = |(index, event): (usize, &'a CalendarEvent)| {
            let time = |time: DateTime<FixedOffset>| format_time(time.time(), use_24_hour);
            let when = match (event.start, event.end) {
                (Some(start), Some(end)) if event.day == event.last_day && end > start => format!("{} – {}", time(start), time(end)),
                (Some(start), _) if event.day == event.last_day => time(start),
                (Some(start), _) if event.day == day => format!("From {}", time(start)),
                (Some(_), Some(end)) if event.last_day == day => format!("Until {}", time(end)),
                _ => "All day".to_owned(),
            };
            let entity = &calendars[index];
            let shown = DayEvent {
                title: event.summary.clone(),
                detail: if calendars.len() > 1 { format!("{when} · {}", name(entity, self.state(entity))) } else { when },
                calendar: index as i32,
                over: event.start.is_some() && event.end.is_some_and(|end| end <= now),
            };
            (event, shown)
        };
        events.into_iter().map(describe).collect()
    }

    fn calendar_days(&self, card: &Card, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Day> {
        let today = now.date_naive();
        let without_duplicates = card.config["filter_duplicates"] == true;
        (0..7)
            .map(|offset| {
                let day = today + Days::new(offset);
                let events = self.events_on(day, &self.events, &card.entities, without_duplicates, use_24_hour, now);
                Day {
                    title: relative_day(day, today),
                    weekday: day.format("%a").to_string(),
                    number: day.format("%-d").to_string(),
                    month: day.format("%B").to_string(),
                    events: events.into_iter().map(|(_, event)| event).collect(),
                }
            })
            .collect()
    }

    fn card_tiles(&self, card: &Card, use_24_hour: bool, now: DateTime<FixedOffset>) -> Vec<Tile> {
        if card.card_type.contains("calendar") {
            return vec![Tile { kind: "calendar", span: COLUMNS, height: TILE * 2. + GAP, days: self.calendar_days(card, use_24_hour, now), ..Default::default() }];
        }
        let one = card.entities.len() == 1;
        let mut tiles: Vec<_> = card.entities.iter().map(|entity| self.tile(entity, &card.config, use_24_hour, now)).collect();
        for tile in &mut tiles {
            if card.card_type.contains("slider") {
                tile.span = 2;
            }
            tile.slider_card = card.card_type == "custom:material-slider-card";
            if let (true, Some(title)) = (one, &card.title) {
                tile.title = title.clone();
            }
        }
        tiles
    }

    fn tile(&self, entity: &str, config: &Value, use_24_hour: bool, now: DateTime<FixedOffset>) -> Tile {
        let state = self.state(entity);
        // A row in a list of entities can have an icon and a name of its own.
        let row = config["entities"].as_array().into_iter().flatten().find(|row| row["entity"] == entity).unwrap_or(config);
        let mut tile = Tile {
            kind: "tile",
            span: 1,
            height: TILE,
            entity: entity.to_owned(),
            title: row["name"].as_str().map_or_else(|| name(entity, state), str::to_owned),
            clickable: is_available(state) && action(entity).is_some(),
            icon: self.icon(entity, row),
            ..Default::default()
        };
        match domain(entity) {
            // Buttons and scenes have no useful state before their first use.
            "button" | "input_button" | "scene" if text(state) != "unavailable" && !state.is_null() => {
                tile.clickable = true;
                tile.status = "Tap to run".into();
            }
            "light" => {
                let light = self.light(entity);
                (tile.kind, tile.on, tile.level) = ("slider", light.on, light.level);
            }
            _ if !is_available(state) => tile.status = "Unavailable".into(),
            "climate" => {
                let climate = self.climate(entity);
                (tile.kind, tile.span, tile.clickable, tile.status) = ("climate", 2, climate.available, climate.status);
                (tile.target, tile.minimum, tile.maximum) = (climate.target, climate.minimum, climate.maximum);
            }
            "weather" => tile.status = weather(state),
            "script" => tile.status = if text(state) == "on" { "Running" } else { "Tap to run" }.into(),
            _ => {
                tile.on = text(state) == "on" && tile.clickable;
                tile.status = describe_state(state, config, use_24_hour, now);
            }
        }
        tile
    }
}

/// If a section has exactly two slider cards, the second one moves into the lower half of the first one's place.
fn pair_sliders(blocks: &mut [Block]) {
    let sliders: Vec<_> = blocks.iter().enumerate().flat_map(|(block, content)| content.tiles.iter().enumerate().filter(|(_, tile)| tile.slider_card).map(move |(tile, _)| (block, tile))).collect();
    let [(first_block, first), (second_block, second)] = sliders[..] else { return };
    let mut lower = blocks[second_block].tiles.remove(second);
    let upper = &mut blocks[first_block].tiles[first];
    upper.height = (TILE - GAP) / 2.;
    (lower.span, lower.height) = (0, upper.height);
    blocks[first_block].tiles.insert(first + 1, lower);
}

impl Layout {
    fn add_row(&mut self, row: Vec<(Vec<Block>, usize)>) {
        if row.is_empty() {
            return;
        }
        let top = if self.height > 0. { self.height + GROUP_GAP } else { 0. };
        // Fill the row, but do not stretch a single tile across all of it.
        let columns = row.iter().map(|(_, columns)| columns).sum::<usize>().max(2);
        let free = PAGE_WIDTH - GROUP_GAP * (row.len() - 1) as f32;
        let mut x = 0.;
        for (blocks, own) in row {
            let width = (free * own as f32 / columns as f32).floor();
            let cell = (width - 2. * PADDING - GAP * (own - 1) as f32) / own as f32;
            let mut y = top + PADDING;
            for (index, block) in blocks.into_iter().enumerate() {
                if index > 0 {
                    y += GAP;
                }
                if let Some(text) = block.title.filter(|title| !title.is_empty()) {
                    self.headings.push(Heading { text, x: x + PADDING, y, width: width - 2. * PADDING });
                    y += HEADING;
                }
                let (mut column, mut row_height) = (0, 0f32);
                for mut tile in block.tiles {
                    if let (0, Some(above)) = (tile.span, self.tiles.last()) {
                        (tile.x, tile.y, tile.width) = (above.x, above.y + above.height + GAP, above.width);
                        row_height = row_height.max(above.height + GAP + tile.height);
                        self.tiles.push(tile);
                        continue;
                    }
                    let span = tile.span.min(own);
                    if column + span > own {
                        y += row_height + GAP;
                        (column, row_height) = (0, 0.);
                    }
                    let left = (column as f32 * (cell + GAP)).round();
                    let right = ((column + span) as f32 * (cell + GAP) - GAP).round();
                    (tile.x, tile.y, tile.width) = (x + PADDING + left, y, right - left);
                    row_height = row_height.max(tile.height);
                    column += span;
                    self.tiles.push(tile);
                }
                y += row_height;
            }
            self.groups.push(Group { x, y: top, width, height: y + PADDING - top });
            self.height = self.height.max(y + PADDING);
            x += width + GROUP_GAP;
        }
    }
}

/// Picks from a rule such as `{"default": "mdi:battery", "state": {"on": …}, "range": {"10": …}}`.
fn rule_icon<'a>(rule: &'a Value, state: &str) -> Option<&'a str> {
    let by_range = || {
        let value: f64 = state.parse().ok()?;
        let steps = rule["range"].as_object()?.iter().filter_map(|(step, icon)| Some((step.parse::<f64>().ok()?, icon.as_str()?)));
        steps.filter(|(step, _)| *step <= value).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, icon)| icon)
    };
    rule["state"][state].as_str().or_else(by_range).or_else(|| rule["default"].as_str())
}

/// The service that a card's `tap_action` calls, if it calls one.
fn tapped_service(tap: &Value) -> Option<Routine> {
    if !matches!(tap["action"].as_str()?, "perform-action" | "call-service") {
        return None;
    }
    let (domain, service) = tap["perform_action"].as_str().or(tap["service"].as_str())?.split_once('.')?;
    let mut data = tap["data"].as_object().or(tap["service_data"].as_object()).cloned().unwrap_or_default();
    data.extend(tap["target"].as_object().cloned().unwrap_or_default());
    let entities: Vec<_> = items(&data.get("entity_id").cloned().unwrap_or_default()).filter_map(Value::as_str).map(str::to_owned).collect();
    let (domain, service) = (domain.to_owned(), service.to_owned());
    // `script.good_morning` waits until the script is over; this way it only starts it.
    if domain == "script" && !matches!(service.as_str(), "turn_on" | "turn_off" | "toggle" | "reload") {
        let entity = format!("script.{service}");
        let mut start = serde_json::Map::from_iter([("entity_id".to_owned(), entity.as_str().into())]);
        if !data.is_empty() {
            start.insert("variables".into(), Value::Object(data));
        }
        return Some(Routine { entity, domain, service: "turn_on".into(), data: Value::Object(start), ..Default::default() });
    }
    // With one entity, its name, icon and state are the routine's.
    let entity = if let [entity] = entities.as_slice() { entity.clone() } else { String::new() };
    Some(Routine { entity, domain, service, data: Value::Object(data), ..Default::default() })
}

/// The service that tapping an entity's tile calls.
pub fn action(entity: &str) -> Option<&'static str> {
    match domain(entity) {
        "light" | "switch" | "input_boolean" | "fan" => Some("toggle"),
        "button" | "input_button" => Some("press"),
        "script" | "scene" => Some("turn_on"),
        "media_player" => Some("media_play_pause"),
        _ => None,
    }
}

fn weather(state: &Value) -> String {
    let condition = match text(state) {
        "partlycloudy" => "Partly cloudy".to_owned(),
        "clear-night" => "Clear".to_owned(),
        "lightning-rainy" => "Thunderstorm".to_owned(),
        "snowy-rainy" => "Sleet".to_owned(),
        "windy-variant" => "Windy".to_owned(),
        condition => capitalised(&condition.replace('-', " ")),
    };
    match attribute(state, "temperature").as_f64() {
        Some(degrees) => format!("{degrees:.0}° {condition}"),
        None => condition,
    }
}

fn describe_state(state: &Value, config: &Value, use_24_hour: bool, now: DateTime<FixedOffset>) -> String {
    let value = text(state);
    let date_or_time = |time: Option<NaiveTime>, day: Option<NaiveDate>| {
        let day = day.map(|day| if config["format"] == "relative" || (day - now.date_naive()).num_days().abs() <= 1 { relative_day(day, now.date_naive()) } else { day.format("%a %-d %b").to_string() });
        day.into_iter().chain(time.map(|time| format_time(time, use_24_hour))).collect::<Vec<_>>().join(" ")
    };
    if let Ok(moment) = DateTime::parse_from_rfc3339(value) {
        let moment = moment.with_timezone(now.offset());
        return date_or_time(Some(moment.time()), Some(moment.date_naive()));
    }
    if let Ok(day) = value.parse::<NaiveDate>() {
        return date_or_time(None, Some(day));
    }
    if let Ok(time) = NaiveTime::parse_from_str(value, "%H:%M:%S") {
        return date_or_time(Some(time), None);
    }
    match attribute(state, "unit_of_measurement").as_str() {
        Some(unit) => format!("{value} {unit}"),
        None => capitalised(&value.replace('_', " ")),
    }
}

pub fn relative_day(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        days if days > 0 && days < 7 => day.format("%A").to_string(),
        days if days > 0 => format!("In {days} days"),
        days => format!("{} days ago", -days),
    }
}

fn duration(length: chrono::TimeDelta) -> String {
    match (length.num_minutes() / 60, length.num_minutes() % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} hr"),
        (hours, minutes) => format!("{hours} hr {minutes} min"),
    }
}

pub fn greeting(now: DateTime<FixedOffset>) -> &'static str {
    match now.hour() {
        5..12 => "Good morning",
        12..17 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_assistant::parse_dashboard;
    use serde_json::json;

    fn now() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-21T09:00:00-08:00").unwrap()
    }

    fn model(states: &[(&str, &str, Value)]) -> Model {
        let states = states.iter().map(|(entity, state, attributes)| ((*entity).to_owned(), json!({"state": state, "attributes": attributes})));
        Model { connection: Connection::Connected, states: states.collect(), ..Default::default() }
    }

    #[test]
    fn empty_home_shows_nothing_available() {
        let view = Model::default().view(&Settings::default(), now());
        assert!(!view.light.available && !view.climate.available && !view.media.available);
        assert_eq!(view.agenda.next_title, "Calendar unavailable");
        assert_eq!((view.routines, view.layout), (Vec::new(), Layout::default()));
    }

    #[test]
    fn fahrenheit_thermostat_uses_its_own_limits() {
        let view = model(&[("climate.hall", "heat", json!({"temperature": 68, "current_temperature": 66.4, "min_temp": 45, "max_temp": 95}))]).view(&Settings::default(), now());
        assert_eq!(view.climate, Climate { entity: "climate.hall".into(), available: true, target: 68, minimum: 45, maximum: 95, status: "Heating".into() });
    }

    #[test]
    fn settings_choose_the_light() {
        let model = model(&[("light.a", "on", json!({"brightness": 128})), ("light.b", "off", json!({}))]);
        let mut settings = Settings::default();
        assert_eq!((model.view(&settings, now()).light.entity.as_str(), model.view(&settings, now()).light.level), ("light.a", 50.));
        settings.entities.light = "light.b".into();
        assert_eq!(model.view(&settings, now()).light.entity, "light.b");
    }

    #[test]
    fn media_position_runs_on_while_playing() {
        let media = json!({"media_title": "Song", "media_duration": 200, "media_position": 30, "media_position_updated_at": "2026-12-21T16:59:00+00:00", "volume_level": 0.42});
        let playing = model(&[("media_player.den", "playing", media.clone())]).view(&Settings::default(), now()).media;
        assert_eq!((playing.position, playing.volume, playing.playing), (90., 42., true));
        assert_eq!(model(&[("media_player.den", "paused", media)]).view(&Settings::default(), now()).media.position, 30.);
    }

    #[test]
    fn sendspin_shows_when_it_plays_or_nothing_else_does() {
        let mut state = PlaybackState { server: "Music Assistant".into(), playing: true, title: "Song".into(), artist: "Band".into(), album: "Album".into(), position: 5., measured: now().timestamp_millis() - 3000, speed: 1., length: 60., ..Default::default() };
        let home = Media { playing: true, title: "Song".into(), picture: "/cover".into(), ..Default::default() };
        let shown = Media::from_sendspin(&state, "Kitchen", 40, &home, now()).unwrap();
        assert_eq!((shown.artist.as_str(), shown.position, shown.volume, shown.picture.as_str()), ("Band · Album", 8., 40., "/cover"));
        state.playing = false;
        assert_eq!(Media::from_sendspin(&state, "Kitchen", 40, &home, now()), None);
        let shown = Media::from_sendspin(&state, "Kitchen", 40, &Media::default(), now()).unwrap();
        assert_eq!((shown.playing, shown.position, shown.picture.as_str()), (false, 5., ""));
        assert_eq!(Media::from_sendspin(&PlaybackState::default(), "Kitchen", 40, &Media::default(), now()), None);
    }

    #[test]
    fn alarm_converts_to_home_time_and_past_alarms_hide() {
        let alarm = |time: &str| model(&[("sensor.phone_next_alarm", time, json!({}))]).view(&Settings::default(), now()).agenda.alarm;
        assert_eq!(alarm("2026-12-22T15:30:00+00:00"), "7:30 AM");
        assert_eq!(alarm("2026-12-23T18:30:00+00:00"), "Wed 10:30 AM");
        assert_eq!(alarm("2026-12-21T15:30:00+00:00"), "");
    }

    #[test]
    fn agenda_finds_the_next_event() {
        let event = |start: &str, end: &str, summary: &str| {
            let start = DateTime::parse_from_rfc3339(start).unwrap();
            CalendarEvent { day: start.date_naive(), last_day: start.date_naive(), start: Some(start), end: DateTime::parse_from_rfc3339(end).ok(), summary: summary.into() }
        };
        let mut model = model(&[]);
        let day = now().date_naive();
        model.events.insert("calendar.a".into(), vec![
            event("2026-12-21T08:00:00-08:00", "2026-12-21T08:30:00-08:00", "Over"),
            event("2026-12-21T14:00:00-08:00", "2026-12-21T15:30:00-08:00", "Dentist"),
            CalendarEvent { day, last_day: day, start: None, end: None, summary: "Holiday".into() },
        ]);
        let agenda = model.view(&Settings::default(), now()).agenda;
        assert_eq!((agenda.next_time.as_str(), agenda.next_title.as_str(), agenda.next_detail.as_str()), ("2:00 PM", "Dentist", "1 hr 30 min"));
        assert_eq!(agenda.glance, "Holiday · 1 more event today");
    }

    #[test]
    fn sections_become_groups() {
        let mut model = model(&[("light.a", "on", json!({})), ("switch.b", "on", json!({"friendly_name": "Fan"})), ("sensor.c", "21.5", json!({"unit_of_measurement": "°C"})), ("climate.d", "heat", json!({"temperature": 20}))]);
        let tile = |entity: &str| json!({"type": "tile", "entity": entity});
        model.cards = parse_dashboard(&json!({"views": [{"sections": [
            {"cards": [{"type": "custom:material-slider-card", "entity": "light.a"}, tile("switch.b"), tile("sensor.c"), tile("switch.b")]},
            {"cards": [tile("sensor.c"), {"type": "markdown", "content": "hi"}]},
            {"cards": [tile("switch.b")]},
            {"cards": [{"type": "custom:calendar-card-pro", "entities": ["calendar.x"]}]},
            {"title": "Climate", "cards": [{"type": "thermostat", "entity": "climate.d"}]},
            {"cards": [{"type": "markdown", "content": "nothing to show"}]},
        ]}]}));
        let layout = model.view(&Settings::default(), now()).layout;
        let placed: Vec<_> = layout.tiles.iter().map(|tile| (tile.kind, tile.x, tile.y, tile.width)).collect();
        assert_eq!(placed, [
            ("slider", 8., 8., 424.), ("tile", 440., 8., 208.), ("tile", 656., 8., 208.), ("tile", 8., 208., 208.),
            // Two short sections share a row and fill it.
            ("tile", 8., 428., 414.), ("tile", 450., 428., 414.),
            ("calendar", 8., 648., 856.),
            ("climate", 8., 1108., 856.),
        ]);
        let groups: Vec<_> = layout.groups.iter().map(|group| (group.x, group.y, group.width, group.height)).collect();
        assert_eq!(groups, [(0., 0., 872., 408.), (0., 420., 430., 208.), (442., 420., 430., 208.), (0., 640., 872., 408.), (0., 1060., 872., 248.)]);
        assert_eq!(layout.headings, [Heading { text: "Climate".into(), x: 8., y: 1068., width: 856. }]);
        assert_eq!((layout.tiles[1].title.as_str(), layout.tiles[1].on, layout.tiles[2].status.as_str()), ("Fan", true, "21.5 °C"));
        assert_eq!(layout.height, 1308.);
    }

    #[test]
    fn routines_follow_their_conditions_and_stay_out_of_home_control() {
        let mut model = model(&[
            ("light.a", "on", json!({})),
            ("script.good_morning", "off", json!({"friendly_name": "Good morning", "last_triggered": "2026-12-21T15:02:00+00:00"})),
            ("script.good_night", "off", json!({"friendly_name": "Good night", "last_triggered": "2026-12-20T07:00:00+00:00"})),
            ("scene.movie", "unknown", json!({"friendly_name": "Movie"})),
            ("input_boolean.away", "off", json!({})),
        ]);
        let time = |after: &str, before: &str| json!([{"condition": "time", "after": after, "before": before}]);
        model.cards = parse_dashboard(&json!({"views": [{"sections": [
            {"cards": [{"type": "heading", "heading": "Routines"},
                {"type": "tile", "entity": "script.good_morning", "visibility": time("05:00", "12:00")},
                {"type": "tile", "entity": "script.good_night", "name": "Bedtime", "visibility": time("20:00", "03:00")},
                {"type": "button", "name": "Leaving", "tap_action": {"action": "perform-action", "perform_action": "script.leaving", "data": {"fast": true}, "confirmation": true},
                    "visibility": [{"condition": "state", "entity": "input_boolean.away", "state": "off"}]},
                {"type": "tile", "entity": "scene.movie", "visibility": time("18:00", "23:00")},
                {"type": "markdown", "content": "not a routine"}]},
            {"cards": [{"type": "tile", "entity": "light.a"}]},
        ]}]}));
        let shown = |model: &Model, at: &str| {
            let view = model.view(&Settings::default(), DateTime::parse_from_rfc3339(&format!("2026-12-21T{at}:00-08:00")).unwrap());
            assert_eq!(view.layout.tiles.iter().map(|tile| tile.entity.as_str()).collect::<Vec<_>>(), ["light.a"]);
            assert!(view.layout.headings.is_empty());
            view.routines.into_iter().map(|routine| (routine.title, routine.status)).collect::<Vec<_>>()
        };
        let routine = |title: &str, status: &str| (title.to_owned(), status.to_owned());
        assert_eq!(shown(&model, "09:00"), [routine("Good morning", "Ran 7:02 AM"), routine("Leaving", "Unavailable")]);
        assert_eq!(shown(&model, "21:00"), [routine("Bedtime", "Tap to run"), routine("Leaving", "Unavailable"), routine("Movie", "Tap to run")]);
        model.states.insert("input_boolean.away".into(), json!({"state": "on", "attributes": {}}));
        assert_eq!(shown(&model, "14:00"), []);
        model.states.insert("input_boolean.away".into(), json!({"state": "off", "attributes": {}}));
        model.states.insert("script.leaving".into(), json!({"state": "on", "attributes": {}}));
        let leaving = model.view(&Settings::default(), now()).routines.remove(1);
        assert_eq!((leaving.status.as_str(), leaving.confirm, leaving.clickable), ("Running", true, true));
        assert_eq!((leaving.domain.as_str(), leaving.service.as_str(), leaving.data), ("script", "turn_on", json!({"entity_id": "script.leaving", "variables": {"fast": true}})));
    }

    #[test]
    fn the_for_you_section_gives_its_first_two_visible_cards() {
        let mut model = model(&[
            ("light.a", "on", json!({})),
            ("light.b", "on", json!({})),
            ("switch.fan", "off", json!({})),
            ("climate.hall", "heat", json!({"temperature": 20})),
            ("input_boolean.home", "on", json!({})),
        ]);
        let when = |state: &str| json!([{"condition": "state", "entity": "input_boolean.home", "state": state}]);
        let mut section = json!({"cards": [{"type": "heading", "heading": "For you"},
            {"type": "markdown", "content": "nothing to show"},
            {"type": "calendar", "entities": ["calendar.a"]},
            {"type": "tile", "entity": "switch.fan", "visibility": when("off")},
            {"type": "entities", "entities": ["light.b", "light.a"]},
            {"type": "thermostat", "entity": "climate.hall", "name": "Heating", "visibility": when("on")},
            {"type": "tile", "entity": "light.a", "visibility": when("on")}]});
        let mut shown = |section: &Value, home: &str| {
            model.cards = parse_dashboard(&json!({"views": [{"sections": [section, {"cards": [{"type": "tile", "entity": "light.a"}]}]}]}));
            model.states.insert("input_boolean.home".into(), json!({"state": home, "attributes": {}}));
            let view = model.view(&Settings::default(), now());
            assert_eq!(view.layout.tiles.iter().map(|tile| tile.entity.as_str()).collect::<Vec<_>>(), ["light.a"], "the section stays out of Home control");
            view.favourites.into_iter().map(|tile| (tile.kind, tile.title)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&section, "on"), [("slider", "b".to_owned()), ("climate", "Heating".to_owned())]);
        assert_eq!(shown(&section, "off"), [("tile", "fan".to_owned()), ("slider", "b".to_owned())]);
        section["visibility"] = when("on");
        assert_eq!(shown(&section, "off"), []);
    }

    #[test]
    fn two_slider_cards_share_one_place() {
        let slider = |entity: &str| json!({"type": "custom:material-slider-card", "entity": entity});
        let light = |entity: &str| json!({"type": "light", "entity": entity});
        let place = |cards: Value| {
            let mut model = model(&[("light.a", "on", json!({})), ("light.b", "on", json!({}))]);
            model.cards = parse_dashboard(&json!({"views": [{"cards": cards}]}));
            let layout = model.view(&Settings::default(), now()).layout;
            (layout.tiles.into_iter().map(|tile| (tile.entity, tile.x, tile.y, tile.width, tile.height)).collect::<Vec<_>>(), layout.height)
        };
        let at = |entity: &str, x, y, width, height| (entity.to_owned(), x, y, width, height);
        let (tiles, height) = place(json!([slider("light.a"), light("light.a"), light("light.b"), slider("light.b")]));
        assert_eq!(tiles, [at("light.a", 8., 8., 424., 92.), at("light.b", 8., 108., 424., 92.), at("light.a", 440., 8., 208., 192.), at("light.b", 656., 8., 208., 192.)]);
        assert_eq!(height, 208.);
        // One or three keep their full height.
        assert!(place(json!([slider("light.a"), light("light.b")])).0.iter().all(|tile| tile.4 == TILE));
        assert!(place(json!([slider("light.a"), slider("light.b"), slider("light.a")])).0.iter().all(|tile| tile.4 == TILE));
    }

    #[test]
    fn icons_follow_the_card_then_the_entity_then_home_assistant() {
        let mut model = model(&[
            ("switch.plug", "off", json!({"device_class": "outlet"})),
            ("binary_sensor.ping", "on", json!({"device_class": "connectivity"})),
            ("sensor.streak", "3", json!({"icon": "mdi:fire"})),
            ("sensor.loss", "3", json!({})),
        ]);
        model.icons = IconRules {
            by_class: json!({
                "switch": {"_": {"default": "mdi:toggle-switch-variant"}, "outlet": {"default": "mdi:power-plug", "state": {"off": "mdi:power-plug-off"}}},
                "binary_sensor": {"connectivity": {"default": "mdi:close-network-outline", "state": {"on": "mdi:check-network-outline"}}},
            }),
            by_integration: json!({"ping": {"sensor": {"loss": {"default": "mdi:alert-circle-outline", "range": {"0": "mdi:check", "50": "mdi:close"}}}}}),
            translations: HashMap::from([("sensor.loss".to_owned(), ("ping".to_owned(), "loss".to_owned()))]),
        };
        let shows = |entity: &str, config: Value, icon: &str| assert_eq!(model.icon(entity, &config), icons::find(icon), "{entity}");
        shows("switch.plug", json!({}), "mdi:power-plug-off");
        shows("switch.plug", json!({"icon": "m3of:lightbulb"}), "m3of:lightbulb");
        shows("switch.plug", json!({"icon": "unknown:set"}), "mdi:power-plug-off");
        shows("binary_sensor.ping", json!({}), "mdi:check-network-outline");
        shows("sensor.streak", json!({}), "mdi:fire");
        shows("sensor.loss", json!({}), "mdi:check");
        shows("person.nobody", json!({}), icons::FALLBACK);
    }

    #[test]
    fn calendar_shows_a_week_with_long_events_on_each_day() {
        let mut model = model(&[("calendar.a", "off", json!({"friendly_name": "Home"})), ("calendar.b", "off", json!({"friendly_name": "Work"}))]);
        let time = |text: &str| DateTime::parse_from_rfc3339(text).ok();
        let day = now().date_naive();
        let breakfast = CalendarEvent { day, last_day: day, start: time("2026-12-21T08:00:00-08:00"), end: time("2026-12-21T08:30:00-08:00"), summary: "Breakfast".into() };
        let trip = CalendarEvent { day, last_day: day + Days::new(1), start: time("2026-12-21T18:00:00-08:00"), end: time("2026-12-22T10:00:00-08:00"), summary: "Trip".into() };
        let holiday = CalendarEvent { day, last_day: day, start: None, end: None, summary: "Holiday".into() };
        model.events.insert("calendar.a".into(), vec![breakfast.clone(), trip, holiday]);
        model.events.insert("calendar.b".into(), vec![breakfast]);
        model.cards = parse_dashboard(&json!({"views": [{"cards": [{"type": "custom:calendar-card-pro", "filter_duplicates": true, "entities": ["calendar.a", "calendar.b"]}]}]}));
        let days = model.view(&Settings::default(), now()).layout.tiles[0].days.clone();
        assert_eq!((days.len(), days[0].title.as_str(), days[1].weekday.as_str(), days[1].number.as_str()), (7, "Today", "Tue", "22"));
        let shown: Vec<_> = days[0].events.iter().map(|event| (event.title.as_str(), event.detail.as_str(), event.over)).collect();
        assert_eq!(shown, [("Holiday", "All day · Home", false), ("Breakfast", "8:00 AM – 8:30 AM · Home", true), ("Trip", "From 6:00 PM · Home", false)]);
        assert_eq!(days[1].events[0].detail, "Until 10:00 AM · Home");
        assert!(days[2].events.is_empty());
    }

    #[test]
    fn badges_show_what_they_are_set_to() {
        let mut model = model(&[("sensor.streak", "12", json!({"friendly_name": "Streak", "unit_of_measurement": "day"}))]);
        model.badges = vec![json!({"entity": "sensor.streak"}), json!({"entity": "sensor.streak", "show_name": true, "show_icon": false}), json!({"entity": "sensor.gone"})];
        let badges = model.view(&Settings::default(), now()).badges;
        assert_eq!(badges.iter().map(|badge| badge.text.as_str()).collect::<Vec<_>>(), ["12 day", "Streak · 12 day"]);
        assert!(badges[0].icon.is_some() && badges[1].icon.is_none());
    }

    #[test]
    fn states_read_well() {
        let show = |value: &str, config: Value| describe_state(&json!({"state": value, "attributes": {}}), &config, false, now());
        assert_eq!(show("on", json!({})), "On");
        assert_eq!(show("18:05:00", json!({})), "6:05 PM");
        assert_eq!(show("2026-12-22", json!({})), "Tomorrow");
        assert_eq!(show("2026-12-31", json!({"format": "relative"})), "In 10 days");
        assert_eq!(show("2026-12-31", json!({})), "Thu 31 Dec");
    }
}
