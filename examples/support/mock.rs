//! A small stand-in for Home Assistant: the websocket and REST calls that Rosebud uses.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tungstenite::Message;

pub const TOKEN: &str = "mock-token";

#[derive(Default)]
struct Home {
    states: BTreeMap<String, Value>,
    /// The entity registry's options for lights.
    light_options: BTreeMap<String, Value>,
    calls: Vec<(String, Value)>,
    /// Everything ever sent to subscribers; each connection remembers how far it got.
    events: Vec<Value>,
    refuse_services: bool,
    /// Set once the display has registered as a phone app. Counts the registrations.
    apps: usize,
    accept: bool,
    /// Goes up to drop all open connections.
    cut: usize,
}

#[derive(Clone)]
pub struct Mock {
    home: Arc<Mutex<Home>>,
    pub logins: Arc<AtomicUsize>,
    pub url: String,
}

#[allow(dead_code)]
impl Mock {
    pub fn start(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mock = Self { home: Arc::new(Mutex::new(Home { states: states(), light_options: light_options(), accept: true, ..Default::default() })), logins: Arc::default(), url };
        let server = mock.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                thread::spawn(move || server.serve(stream));
            }
        });
        mock
    }

    /// Service calls so far, oldest first, as ("light.turn_on", data). Empties the list.
    pub fn take_calls(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.home.lock().unwrap().calls)
    }
    pub fn call_count(&self) -> usize {
        self.home.lock().unwrap().calls.len()
    }
    pub fn refuse_services(&self, refuse: bool) {
        self.home.lock().unwrap().refuse_services = refuse;
    }
    /// Drops every connection and refuses new ones until `accept(true)`.
    pub fn accept(&self, accept: bool) {
        let mut home = self.home.lock().unwrap();
        home.accept = accept;
        home.cut += usize::from(!accept);
    }
    /// Changes an entity the way a wall switch would.
    pub fn change(&self, entity: &str, change: impl FnOnce(&mut Value)) {
        self.home.lock().unwrap().change(entity, change);
    }
    /// What `notify.mobile_app_rosebush` does.
    pub fn push(&self, data: Value) {
        self.home.lock().unwrap().events.push(json!({"push": data}));
    }
    /// Like deleting the display from the phone apps. The next registration gets another webhook.
    pub fn forget_app(&self) {
        self.home.lock().unwrap().apps += 1;
    }
    /// Changes the presets the way Home Assistant's app would.
    pub fn save_presets(&self, light: &str, options: Value) {
        self.home.lock().unwrap().save_presets(light, options);
    }
    pub fn browser_mod(&self, message: &str) {
        self.home.lock().unwrap().events.push(json!({"command": "notification", "message": message}));
    }

    fn serve(&self, stream: TcpStream) {
        if !self.home.lock().unwrap().accept {
            return;
        }
        let mut start = [0; 256];
        let read = stream.peek(&mut start).unwrap_or(0);
        if String::from_utf8_lossy(&start[..read]).starts_with("GET /api/websocket") {
            let _ = self.websocket(stream);
        } else {
            let _ = self.http(stream);
        }
    }

    fn websocket(&self, stream: TcpStream) -> Result<(), Box<dyn std::error::Error>> {
        let mut socket = tungstenite::accept(stream).map_err(|error| error.to_string())?;
        let send = |socket: &mut tungstenite::WebSocket<TcpStream>, message: Value| socket.send(Message::text(message.to_string()));
        send(&mut socket, json!({"type": "auth_required", "ha_version": "mock"}))?;
        let auth: Value = serde_json::from_str(&socket.read()?.to_string())?;
        self.logins.fetch_add(1, Ordering::Relaxed);
        if auth["access_token"] != TOKEN {
            send(&mut socket, json!({"type": "auth_invalid", "message": "Invalid access token"}))?;
            return Ok(());
        }
        send(&mut socket, json!({"type": "auth_ok"}))?;
        socket.get_mut().set_read_timeout(Some(Duration::from_millis(20)))?;
        let (mut sent, cut) = {
            let home = self.home.lock().unwrap();
            (home.events.len(), home.cut)
        };
        let (mut states_id, mut browser_id, mut push_id) = (Value::Null, Value::Null, Value::Null);
        let (mut run_id, mut heard) = (Value::Null, 0);
        loop {
            let waiting = {
                let home = self.home.lock().unwrap();
                if home.cut != cut {
                    return Ok(());
                }
                let waiting = home.events[sent..].to_vec();
                sent = home.events.len();
                waiting
            };
            for event in waiting {
                let (id, event) = match event.get("push") {
                    Some(push) => (&push_id, push),
                    None => (if event["command"].is_null() { &states_id } else { &browser_id }, &event),
                };
                if !id.is_null() {
                    send(&mut socket, json!({"id": id, "type": "event", "event": event}))?;
                }
            }
            let message = match socket.read() {
                Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text)?,
                // Speech for `assist_pipeline/run`. It ends with an empty message, or when this has heard enough.
                Ok(Message::Binary(sound)) => {
                    assert_eq!(sound[0], 7, "the number of the run");
                    heard += sound.len() - 1;
                    if !run_id.is_null() && (sound.len() == 1 || heard > 3 * 32_000) {
                        send(&mut socket, json!({"id": run_id, "type": "event", "event": {"type": "stt-vad-end", "data": {}}}))?;
                        send(&mut socket, json!({"id": run_id, "type": "event", "event": {"type": "stt-end", "data": {"stt_output": {"text": " Repot it in spring."}}}}))?;
                        run_id = Value::Null;
                    }
                    continue;
                }
                Ok(_) => continue,
                Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                Err(error) => return Err(error.into()),
            };
            let id = message["id"].clone();
            let result = match message["type"].as_str().unwrap_or_default() {
                "auth/current_user" => Ok(json!({"id": "display", "name": "Display"})),
                "ping" => {
                    send(&mut socket, json!({"id": id, "type": "pong"}))?;
                    continue;
                }
                "subscribe_events" => {
                    if message["event_type"] == "state_changed" {
                        states_id = id.clone();
                    }
                    Ok(Value::Null)
                }
                "get_states" => Ok(self.home.lock().unwrap().states.values().cloned().collect()),
                "lovelace/config" if message["url_path"].is_null() => Ok(dashboard()),
                "lovelace/config" if message["url_path"] == "energy-wall" => Ok(json!({"views": [{"cards": [{"type": "tile", "entity": "sensor.power"}]}]})),
                "lovelace/config" => Err("Unknown config specified"),
                "frontend/get_icons" if message["category"] == "entity_component" => Ok(json!({"resources": {
                    "switch": {"_": {"default": "mdi:toggle-switch-variant"}, "outlet": {"default": "mdi:power-plug", "state": {"off": "mdi:power-plug-off"}}},
                    "binary_sensor": {"connectivity": {"default": "mdi:close-network-outline", "state": {"on": "mdi:check-network-outline"}}},
                    "climate": {"_": {"default": "mdi:thermostat"}},
                    "weather": {"_": {"default": "mdi:weather-partly-cloudy"}},
                }})),
                "config/entity_registry/get_entries" => {
                    let home = self.home.lock().unwrap();
                    let entry = |entity: &str| home.light_options.get(entity).map(|options| json!({"entity_id": entity, "options": {"light": options}, "platform": "mock"}));
                    let entry = |entity: &str| match entity {
                        "select.wall_assistant" => Some(json!({"entity_id": entity, "platform": "esphome", "unique_id": "02:00:00:00:00:0A-pipeline"})),
                        "select.wall_assistant_2" => Some(json!({"entity_id": entity, "platform": "esphome", "unique_id": "02:00:00:00:00:0A-pipeline_2"})),
                        "select.other_assistant" => Some(json!({"entity_id": entity, "platform": "esphome", "unique_id": "02:00:00:00:00:0B-pipeline"})),
                        _ => entry(entity),
                    };
                    Ok(message["entity_ids"].as_array().unwrap().iter().filter_map(Value::as_str).map(|entity| (entity.to_owned(), json!(entry(entity)))).collect())
                }
                "config/entity_registry/update" => {
                    let mut home = self.home.lock().unwrap();
                    if home.refuse_services {
                        Err("Unauthorized")
                    } else {
                        let mut data = message.clone();
                        data.as_object_mut().unwrap().retain(|name, _| name != "id" && name != "type");
                        home.calls.push(("registry.update".into(), data));
                        home.save_presets(message["entity_id"].as_str().unwrap(), message["options"].clone());
                        Ok(json!({"entity_entry": {}}))
                    }
                }
                "lovelace/dashboards/list" => Ok(json!([{"url_path": "energy-wall", "title": "Energy"}])),
                "mobile_app/push_notification_channel" if message["webhook_id"] == format!("webhook-{}", self.home.lock().unwrap().apps) => {
                    push_id = id.clone();
                    Ok(Value::Null)
                }
                "mobile_app/push_notification_channel" => Err("Webhook ID not found"),
                "browser_mod/connect" => {
                    browser_id = id.clone();
                    Ok(Value::Null)
                }
                "browser_mod/register" => continue,
                "assist_pipeline/pipeline/list" => Ok(json!({"preferred_pipeline": "two", "pipelines": [
                    {"id": "one", "tts_engine": "tts.other", "tts_language": "de", "tts_voice": null},
                    {"id": "two", "tts_engine": "tts.mock", "tts_language": "en-GB", "tts_voice": "alba"},
                ]})),
                "assist_pipeline/run" => {
                    assert_eq!((&message["start_stage"], &message["end_stage"]), (&json!("stt"), &json!("stt")));
                    send(&mut socket, json!({"id": id, "type": "result", "success": true, "result": null}))?;
                    send(&mut socket, json!({"id": id, "type": "event", "event": {"type": "run-start", "data": {"runner_data": {"stt_binary_handler_id": 7}}}}))?;
                    (run_id, heard) = (id, 0);
                    continue;
                }
                _ => Err("Unknown command"),
            };
            let answer = match result {
                Ok(result) => json!({"id": id, "type": "result", "success": true, "result": result}),
                Err(error) => json!({"id": id, "type": "result", "success": false, "error": {"code": "error", "message": error}}),
            };
            send(&mut socket, answer)?;
        }
    }

    fn http(&self, stream: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let (mut length, mut authorized) = (0, false);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(": ").unwrap_or((line, ""));
            match name.to_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap_or(0),
                "authorization" => authorized = value == format!("Bearer {TOKEN}"),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let path = first.split(' ').nth(1).unwrap_or_default();
        let now = chrono::Local::now();
        let (status, kind, answer) = if path.starts_with("/art.png") {
            ("200 OK", "image/png", art())
        } else if path == "/api/tts_proxy/chime.flac" {
            ("200 OK", "audio/flac", include_bytes!("../../assets/voice/sounds/timer_finished.flac").to_vec())
        } else if !authorized {
            ("401 Unauthorized", "text/plain", Vec::new())
        } else if path == "/api/template" {
            ("200 OK", "text/plain", now.to_rfc3339().into_bytes())
        } else if path.starts_with("/api/calendars/calendar.family") {
            let at = |days, time: &str| format!("{}T{time}{}", (now + chrono::Days::new(days)).format("%Y-%m-%d"), now.format("%:z"));
            let today = now.date_naive();
            let this_month = today - chrono::Days::new(chrono::Datelike::day0(&today).into());
            let next_month = (this_month + chrono::Months::new(1) + chrono::Days::new(14)).to_string();
            // Three events on the 10th, in the first month after that whose days take five rows.
            let five_rows = (2..).map(|months| this_month + chrono::Months::new(months)).find(|first| {
                let blank = chrono::Datelike::weekday(first).num_days_from_sunday() as i64;
                (29..=35).contains(&(blank + (*first + chrono::Months::new(1) - *first).num_days()))
            });
            let full = (five_rows.unwrap() + chrono::Days::new(9)).to_string();
            let on_full = |hour: u32| format!("{full}T{hour:02}:00:00{}", now.format("%:z"));
            let next = |time: &str| format!("{next_month}T{time}:00{}", now.format("%:z"));
            let yesterday = |time: &str| format!("{}T{time}:00{}", today - chrono::Days::new(1), now.format("%:z"));
            // A crowded day.
            let mut events = json!([
                {"summary": "Theatre", "start": {"dateTime": next("10:00")}, "end": {"dateTime": next("12:30")}},
                {"summary": "Call the plumber", "start": {"dateTime": next("10:30")}, "end": {"dateTime": next("10:45")}},
                {"summary": "Parcel arrives", "start": {"dateTime": next("11:30")}, "end": {"dateTime": next("13:00")}},
                {"summary": "Lunch with Alex", "start": {"dateTime": next("13:00")}, "end": {"dateTime": next("13:30")}},
                {"summary": "Holiday", "start": {"date": next_month}, "end": {"date": next_month}},
                {"summary": "Market", "start": {"date": full}, "end": {"date": full}},
                {"summary": "Football", "start": {"dateTime": on_full(11)}, "end": {"dateTime": on_full(12)}},
                {"summary": "A name that is far too long for one day", "start": {"dateTime": on_full(15)}, "end": {"dateTime": on_full(16)}},
                {"summary": "Dentist", "start": {"dateTime": yesterday("09:00")}, "end": {"dateTime": yesterday("11:00")}},
                {"summary": "Swimming lesson", "start": {"dateTime": at(1, "16:00:00")}, "end": {"dateTime": at(1, "16:45:00")}},
                {"summary": "Bin day", "start": {"date": now.format("%Y-%m-%d").to_string()}, "end": {"date": now.format("%Y-%m-%d").to_string()}},
            ]);
            // Only what was asked for. Dates in this form sort like text.
            let asked = |end: &str| path.split(['?', '&']).find_map(|part| part.strip_prefix(end)).and_then(|date| date.get(..10)).unwrap_or_default().to_owned();
            let (from, to) = (asked("start="), asked("end="));
            events.as_array_mut().unwrap().retain(|event| {
                let start = &event["start"];
                let day = start["dateTime"].as_str().or(start["date"].as_str()).unwrap()[..10].to_owned();
                from <= day && day < to
            });
            ("200 OK", "application/json", events.to_string().into_bytes())
        } else if let Some(service) = path.strip_prefix("/api/services/") {
            let mut home = self.home.lock().unwrap();
            if home.refuse_services {
                ("500 Internal Server Error", "text/plain", Vec::new())
            } else {
                home.call(&service.replace('/', "."), serde_json::from_slice(&body).unwrap_or_default());
                ("200 OK", "application/json", b"[]".to_vec())
            }
        } else if let Some(flow) = path.strip_prefix("/api/config/config_entries/flow") {
            // The dialog that adds an ESPHome device: its address, then its key.
            let data: Value = serde_json::from_slice(&body).unwrap_or_default();
            self.home.lock().unwrap().calls.push((format!("flow{flow}"), data.clone()));
            let answer = if flow.is_empty() {
                json!({"flow_id": "f1", "type": "form", "step_id": "user", "errors": {}})
            } else if data["host"].is_string() {
                json!({"flow_id": "f1", "type": "form", "step_id": "encryption_key", "errors": {}})
            } else {
                json!({"flow_id": "f1", "type": "create_entry", "title": "Rosebush"})
            };
            ("200 OK", "application/json", answer.to_string().into_bytes())
        } else if path == "/api/tts_get_url" {
            self.home.lock().unwrap().calls.push(("tts".into(), serde_json::from_slice(&body).unwrap_or_default()));
            ("200 OK", "application/json", json!({"url": "http://192.0.2.1:8123/api/tts_proxy/chime.flac", "path": "/api/tts_proxy/chime.flac"}).to_string().into_bytes())
        } else if path == "/api/mobile_app/registrations" {
            let data: Value = serde_json::from_slice(&body).unwrap_or_default();
            assert_eq!(data["app_data"]["push_websocket_channel"], true);
            assert!(data["os_version"].is_string());
            let mut home = self.home.lock().unwrap();
            home.apps += 1;
            home.calls.push(("register".into(), json!({"device_id": data["device_id"], "name": data["device_name"]})));
            ("201 Created", "application/json", json!({"webhook_id": format!("webhook-{}", home.apps)}).to_string().into_bytes())
        } else if path == "/api/" {
            ("200 OK", "application/json", b"{}".to_vec())
        } else {
            ("404 Not Found", "text/plain", Vec::new())
        };
        let stream = reader.get_mut();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len())?;
        stream.write_all(&answer)
    }
}

impl Home {
    fn save_presets(&mut self, light: &str, options: Value) {
        self.light_options.insert(light.to_owned(), options);
        self.events.push(json!({"event_type": "entity_registry_updated", "data": {"action": "update", "entity_id": light, "changes": {"options": {}}}}));
    }

    fn change(&mut self, entity: &str, change: impl FnOnce(&mut Value)) {
        let Some(state) = self.states.get_mut(entity) else { return };
        let old = state.clone();
        change(state);
        let event = json!({"event_type": "state_changed", "data": {"entity_id": entity, "old_state": old, "new_state": state}});
        self.events.push(event);
    }

    fn call(&mut self, service: &str, data: Value) {
        println!("mock: {service} {data}");
        let one = std::slice::from_ref(&data["entity_id"]);
        for entity in data["entity_id"].as_array().map_or(one, Vec::as_slice).iter().filter_map(Value::as_str) {
            self.change(entity, |state| {
                let on = state["state"] == "on";
                let attributes = state["attributes"].as_object_mut().unwrap();
                for name in ["temperature", "volume_level", "color_temp_kelvin", "rgb_color", "hs_color"] {
                    if let Some(value) = data.get(name) {
                        attributes.insert(name.into(), value.clone());
                    }
                }
                if let Some(percent) = data["brightness_pct"].as_f64() {
                    attributes.insert("brightness".into(), json!((percent * 2.55).round()));
                }
                for (name, mode) in [("rgb_color", "rgb"), ("hs_color", "hs"), ("color_temp_kelvin", "color_temp")] {
                    if data.get(name).is_some() {
                        attributes.insert("color_mode".into(), mode.into());
                    }
                }
                if data.get("hs_color").is_some() {
                    // The only one that the check picks.
                    attributes.insert("rgb_color".into(), json!([159, 255, 64]));
                }
                if service == "media_player.media_next_track" {
                    attributes.insert("media_title".into(), "Second Song".into());
                    attributes.insert("media_position".into(), json!(0));
                }
                if service == "script.turn_on" {
                    attributes.insert("last_triggered".into(), chrono::Utc::now().to_rfc3339().into());
                    state["state"] = "off".into();
                    return;
                }
                if service == "select.select_option" {
                    state["state"] = data["option"].clone();
                    return;
                }
                let next = match service.split_once('.').unwrap().1 {
                    "toggle" => if on { "off" } else { "on" },
                    "turn_on" if !service.starts_with("scene") && !service.starts_with("script") => "on",
                    "turn_off" => "off",
                    "media_pause" => "paused",
                    "media_play" => "playing",
                    _ => return,
                };
                state["state"] = next.into();
            });
        }
        self.calls.push((service.to_owned(), data));
    }
}

fn light_options() -> BTreeMap<String, Value> {
    let bed = json!({"other": true, "favorite_colors": [{"color_temp_kelvin": 2700}, {"rgb_color": [255, 80, 130]}]});
    [("light.bed".to_owned(), bed), ("light.desk".to_owned(), Value::Null)].into()
}

fn states() -> BTreeMap<String, Value> {
    let updated = chrono::Utc::now().to_rfc3339();
    let alarm = (chrono::Utc::now() + chrono::TimeDelta::hours(9)).to_rfc3339();
    let colour = json!(["color_temp", "rgb"]);
    [
        ("light.bed", "on", json!({"friendly_name": "Bed", "brightness": 128, "supported_color_modes": colour, "color_mode": "color_temp", "color_temp_kelvin": 2700, "min_color_temp_kelvin": 2200, "max_color_temp_kelvin": 6500})),
        ("light.desk", "off", json!({"friendly_name": "Desk", "supported_color_modes": ["brightness"]})),
        ("light.strip", "on", json!({"friendly_name": "Strip", "supported_color_modes": ["hs"], "color_mode": "hs", "hs_color": [10, 90], "rgb_color": [255, 64, 25]})),
        ("light.shed", "unavailable", json!({"friendly_name": "Shed"})),
        ("switch.grill", "off", json!({"friendly_name": "Grill light", "device_class": "outlet"})),
        ("switch.chargers", "on", json!({"friendly_name": "Desk chargers"})),
        ("climate.hall", "heat", json!({"friendly_name": "Hall", "temperature": 68, "current_temperature": 66, "min_temp": 45, "max_temp": 95, "hvac_action": "heating"})),
        ("media_player.den", "playing", json!({"friendly_name": "Den speaker", "media_title": "First Song", "media_artist": "The Mocks", "media_album_name": "Fixtures", "media_duration": 240, "media_position": 60, "media_position_updated_at": updated, "volume_level": 0.4, "source": "Test radio", "entity_picture": "/art.png?token=x"})),
        ("weather.home", "partlycloudy", json!({"friendly_name": "Home", "temperature": 54.2, "temperature_unit": "°F"})),
        ("sensor.phone_next_alarm", alarm.as_str(), json!({"friendly_name": "Phone next alarm", "device_class": "timestamp"})),
        ("sensor.power", "412", json!({"friendly_name": "Power", "unit_of_measurement": "W"})),
        ("binary_sensor.server", "on", json!({"friendly_name": "Server", "device_class": "connectivity"})),
        ("script.good_morning", "off", json!({"friendly_name": "Good morning"})),
        ("script.leaving", "off", json!({"friendly_name": "Leaving home"})),
        ("input_boolean.away", "on", json!({"friendly_name": "Away"})),
        ("input_boolean.favourites", "off", json!({"friendly_name": "Favourites"})),
        ("input_boolean.routines", "on", json!({"friendly_name": "Routines"})),
        ("calendar.family", "off", json!({"friendly_name": "Family"})),
        ("select.wall_assistant", "preferred", json!({"friendly_name": "Wall Assistant", "options": ["preferred", "Local", "Cloud with a rather long name (slow)"]})),
        ("select.wall_assistant_2", "preferred", json!({"friendly_name": "Wall Assistant 2", "options": ["preferred", "Local"]})),
        ("select.other_assistant", "Local", json!({"friendly_name": "Other Assistant", "options": ["preferred", "Local"]})),
    ]
    .into_iter()
    .map(|(entity, state, attributes)| (entity.to_owned(), json!({"entity_id": entity, "state": state, "attributes": attributes})))
    .collect()
}

fn dashboard() -> Value {
    json!({"views": [{"type": "sections", "badges": [{"type": "entity", "entity": "sensor.power"}, {"type": "entity", "entity": "switch.chargers", "show_name": true}], "sections": [
        {"cards": [
            {"type": "custom:material-slider-card", "entity": "light.bed", "icon": "m3of:lightbulb"},
            {"type": "thermostat", "entity": "climate.hall"},
            {"type": "custom:material-slider-card", "entity": "light.desk", "icon": "m3of:lightbulb"},
        ]},
        {"cards": [
            {"type": "heading", "heading": "Switches"},
            {"type": "tile", "entity": "switch.grill", "features": [{"type": "toggle"}]},
            {"type": "tile", "entity": "switch.chargers"},
            {"type": "tile", "entity": "binary_sensor.server"},
            {"type": "tile", "entity": "sensor.phone_next_alarm"},
        ]},
        {"cards": [{"type": "custom:calendar-card-pro", "entities": [{"entity": "calendar.family"}]}, {"type": "weather-forecast", "entity": "weather.home"}, {"type": "tile", "entity": "sensor.power"}, {"type": "light", "entity": "light.bed"}]},
        {"visibility": [{"condition": "state", "entity": "input_boolean.favourites", "state": "on"}], "cards": [
            {"type": "heading", "heading": "For you"},
            {"type": "tile", "entity": "switch.grill", "visibility": [{"condition": "state", "entity": "input_boolean.away", "state": "off"}]},
            {"type": "light", "entity": "light.strip"},
            {"type": "tile", "entity": "switch.chargers", "visibility": [{"condition": "state", "entity": "input_boolean.away", "state": "on"}]},
        ]},
        {"visibility": [{"condition": "state", "entity": "input_boolean.routines", "state": "on"}], "cards": [
            {"type": "heading", "heading": "Routines"},
            {"type": "tile", "entity": "script.good_morning", "icon": "mdi:weather-sunset-up"},
            {"type": "button", "name": "Leaving", "icon": "mdi:exit-run", "visibility": [{"condition": "state", "entity": "input_boolean.away", "state": "off"}],
                "tap_action": {"action": "perform-action", "perform_action": "script.leaving", "confirmation": true}},
            {"type": "tile", "entity": "script.good_morning", "name": "Somebody else's", "visibility": [{"condition": "user", "users": ["other"]}]},
        ]},
    ]}]})
}

fn art() -> Vec<u8> {
    let picture = image::RgbImage::from_fn(300, 300, |x, y| image::Rgb([(x * 255 / 300) as u8, 90, (y * 255 / 300) as u8]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}
