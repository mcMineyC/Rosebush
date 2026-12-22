//! Whether a dashboard card's `visibility` conditions hold, by the rules of Home Assistant's
//! own `validate-condition.ts`.
use chrono::{DateTime, Datelike, FixedOffset, NaiveTime};
use serde_json::Value;
use std::collections::HashMap;

/// This display, for `screen` conditions.
const SCREEN: (f64, f64) = (1024., 600.);

pub struct Surroundings<'a> {
    pub states: &'a HashMap<String, Value>,
    /// The id of the user whose token this is.
    pub user: &'a str,
    pub now: DateTime<FixedOffset>,
}

/// The items of a list, or the one value that stands for a list of one.
pub fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().map_or_else(|| if value.is_null() { &[] } else { std::slice::from_ref(value) }, Vec::as_slice).iter()
}

/// Kinds of conditions in here that `Surroundings::allow` does not know. They count as not met.
pub fn unknown_kinds(conditions: &[Value]) -> Vec<&str> {
    conditions
        .iter()
        .flat_map(|condition| match condition["condition"].as_str() {
            Some("and" | "or" | "not") => items(&condition["conditions"]).flat_map(|inner| unknown_kinds(std::slice::from_ref(inner))).collect(),
            None | Some("state" | "numeric_state" | "time" | "screen" | "user" | "location" | "view_columns") => Vec::new(),
            Some(kind) => vec![kind],
        })
        .collect()
}

impl Surroundings<'_> {
    /// Whether all conditions hold. Conditions that name no entity are about the card's own.
    pub fn allow(&self, conditions: &[Value], entity: &str) -> bool {
        conditions.iter().all(|condition| self.holds(condition, entity))
    }

    fn holds(&self, condition: &Value, entity: &str) -> bool {
        let inner = &condition["conditions"];
        match condition["condition"].as_str() {
            Some("and") => items(inner).all(|inner| self.holds(inner, entity)),
            Some("or") => inner.is_null() || items(inner).any(|inner| self.holds(inner, entity)),
            Some("not") => !items(inner).any(|inner| self.holds(inner, entity)),
            Some("numeric_state") => self.entities(condition, entity).all(|entity| self.numeric_state(condition, entity)),
            Some("time") => self.time(condition),
            Some("screen") => condition["media_query"].as_str().is_some_and(screen),
            Some("user") => !self.user.is_empty() && items(&condition["users"]).any(|user| user == self.user),
            Some("location") => self.location(condition),
            // The number of columns belongs to Home Assistant's own layout.
            Some("view_columns") => true,
            // Older conditional cards leave out the kind.
            None | Some("state") => self.entities(condition, entity).all(|entity| self.state(condition, entity)),
            Some(_) => false,
        }
    }

    fn entities<'a>(&self, condition: &'a Value, own: &'a str) -> impl Iterator<Item = &'a str> + use<'a> {
        let named = if condition["entity_id"].is_null() { &condition["entity"] } else { &condition["entity_id"] };
        let own = Some(own).filter(|_| named.is_null());
        items(named).filter_map(Value::as_str).chain(own)
    }

    fn state_of(&self, entity: &str) -> Option<&str> {
        self.states.get(entity)?["state"].as_str()
    }

    fn state(&self, condition: &Value, entity: &str) -> bool {
        let actual = match condition["attribute"].as_str() {
            Some(attribute) => self.states.get(entity).and_then(|state| plain(&state["attributes"][attribute])),
            None => self.state_of(entity).map(str::to_owned),
        };
        let actual = actual.unwrap_or_else(|| "unknown".to_owned());
        // A wanted value can also be an entity, which stands for its state.
        let among = |wanted: &Value| items(wanted).filter_map(plain).any(|wanted| wanted == actual || self.state_of(&wanted) == Some(&actual));
        match (&condition["state"], &condition["state_not"]) {
            (Value::Null, Value::Null) => false,
            (Value::Null, unwanted) => !among(unwanted),
            (wanted, _) => among(wanted),
        }
    }

    fn numeric_state(&self, condition: &Value, entity: &str) -> bool {
        let state = self.states.get(entity);
        let value = match condition["attribute"].as_str() {
            Some(attribute) => state.and_then(|state| number(&state["attributes"][attribute])),
            None => state.and_then(|state| number(&state["state"])),
        };
        let Some(value) = value else { return false };
        let limit = |name: &str| {
            let limit = &condition[name];
            limit.as_str().and_then(|entity| self.states.get(entity)).map_or_else(|| number(limit), |state| number(&state["state"]))
        };
        limit("above").is_none_or(|above| value > above) && limit("below").is_none_or(|below| value < below)
    }

    /// Both ends count as inside. An `after` later than `before` runs past midnight.
    fn time(&self, condition: &Value) -> bool {
        let today = self.now.weekday().to_string().to_lowercase();
        let mut weekdays = items(&condition["weekdays"]).peekable();
        if weekdays.peek().is_some() && !weekdays.any(|day| *day == today.as_str()) {
            return false;
        }
        let time = |name: &str| {
            let text = condition[name].as_str().filter(|text| !text.is_empty())?;
            NaiveTime::parse_from_str(text, "%H:%M:%S").or_else(|_| NaiveTime::parse_from_str(text, "%H:%M")).ok()
        };
        let now = self.now.time();
        match (time("after"), time("before")) {
            (Some(after), Some(before)) if before < after => now >= after || now <= before,
            (after, before) => after.is_none_or(|after| now >= after) && before.is_none_or(|before| now <= before),
        }
    }

    /// Where the person is who belongs to this token's user.
    fn location(&self, condition: &Value) -> bool {
        let mut people = self.states.iter().filter(|(entity, _)| entity.starts_with("person.")).map(|(_, state)| state);
        let Some(person) = people.find(|person| !self.user.is_empty() && person["attributes"]["user_id"] == self.user) else { return false };
        let place = &person["state"];
        let mut inside = items(&person["attributes"]["in_zones"]);
        items(&condition["locations"]).any(|wanted| wanted == place)
            || (condition["away"] == true && place == "not_home")
            || inside.any(|zone| items(&condition["target"]["entity_id"]).any(|wanted| wanted == zone))
    }
}

/// How Home Assistant writes a value when it compares it as text.
fn plain(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// Understands the media queries that Home Assistant's editor writes: widths, heights and orientation.
fn screen(query: &str) -> bool {
    let feature = |feature: &str| {
        let feature = feature.trim().trim_matches(['(', ')']);
        let Some((name, value)) = feature.split_once(':') else { return matches!(feature, "all" | "screen" | "only screen") };
        let pixels = || value.trim().trim_end_matches("px").parse::<f64>().ok();
        match name.trim() {
            "min-width" => pixels().is_some_and(|width| SCREEN.0 >= width),
            "max-width" => pixels().is_some_and(|width| SCREEN.0 <= width),
            "min-height" => pixels().is_some_and(|height| SCREEN.1 >= height),
            "max-height" => pixels().is_some_and(|height| SCREEN.1 <= height),
            "orientation" => value.trim() == "landscape",
            _ => false,
        }
    };
    query.split(',').any(|part| part.split(" and ").all(feature))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn allows(time: &str, conditions: Value) -> bool {
        let states = [
            ("input_boolean.guest", json!({"state": "on", "attributes": {}})),
            ("sensor.lux", json!({"state": "40", "attributes": {"battery": 80}})),
            ("sensor.limit", json!({"state": "50", "attributes": {}})),
            ("sensor.mode", json!({"state": "on", "attributes": {}})),
            ("script.night", json!({"state": "off", "attributes": {}})),
            ("person.jedi", json!({"state": "home", "attributes": {"user_id": "u1", "in_zones": ["zone.home"]}})),
        ];
        let states = states.into_iter().map(|(entity, state)| (entity.to_owned(), state)).collect();
        // The 21st is a Monday.
        let now = DateTime::parse_from_rfc3339(&format!("2026-12-21T{time}-08:00")).unwrap();
        Surroundings { states: &states, user: "u1", now }.allow(conditions.as_array().unwrap(), "script.night")
    }

    fn check(cases: &[(Value, bool)]) {
        for (condition, expected) in cases {
            assert_eq!(allows("09:00:00", json!([condition])), *expected, "{condition}");
        }
    }

    #[test]
    fn states() {
        assert!(allows("09:00:00", json!([])));
        check(&[
            (json!({"condition": "state", "entity": "input_boolean.guest", "state": "on"}), true),
            (json!({"condition": "state", "entity": "input_boolean.guest", "state": ["off", "unavailable"]}), false),
            (json!({"condition": "state", "entity": "input_boolean.guest", "state_not": "on"}), false),
            (json!({"entity": "input_boolean.guest", "state_not": "off"}), true),
            (json!({"condition": "state", "entity": "input_boolean.guest", "state": "sensor.mode"}), true),
            (json!({"condition": "state", "entity": "input_boolean.guest"}), false),
            (json!({"condition": "state", "entity": "sensor.gone", "state": "unknown"}), true),
            (json!({"condition": "state", "state": "off"}), true),
            (json!({"condition": "state", "entity_id": ["input_boolean.guest", "script.night"], "state": "on"}), false),
            (json!({"condition": "state", "entity": "sensor.lux", "attribute": "battery", "state": "80"}), true),
        ]);
    }

    #[test]
    fn numbers() {
        check(&[
            (json!({"condition": "numeric_state", "entity": "sensor.lux", "below": 50}), true),
            (json!({"condition": "numeric_state", "entity": "sensor.lux", "above": 40}), false),
            (json!({"condition": "numeric_state", "entity": "sensor.lux", "above": "10", "below": "sensor.limit"}), true),
            (json!({"condition": "numeric_state", "entity": "sensor.lux", "attribute": "battery", "above": 90}), false),
            (json!({"condition": "numeric_state", "entity": "input_boolean.guest", "above": 0}), false),
        ]);
    }

    #[test]
    fn times() {
        let morning = json!([{"condition": "time", "after": "05:00", "before": "11:00:00"}]);
        assert!(allows("05:00:00", morning.clone()) && allows("11:00:00", morning.clone()));
        assert!(!allows("04:59:59", morning.clone()) && !allows("11:00:01", morning));
        let night = json!([{"condition": "time", "after": "21:00", "before": "02:00"}]);
        assert!(allows("23:00:00", night.clone()) && allows("01:00:00", night.clone()) && !allows("12:00:00", night));
        check(&[
            (json!({"condition": "time", "weekdays": ["mon", "tue"]}), true),
            (json!({"condition": "time", "after": "08:00", "weekdays": ["sat"]}), false),
        ]);
    }

    #[test]
    fn logic_people_and_screens() {
        let (yes, no) = (json!({"condition": "time", "after": "08:00"}), json!({"condition": "time", "before": "08:00"}));
        check(&[
            (json!({"condition": "and", "conditions": [yes, no]}), false),
            (json!({"condition": "or", "conditions": [no, yes]}), true),
            (json!({"condition": "or", "conditions": []}), false),
            (json!({"condition": "not", "conditions": [no]}), true),
            (json!({"condition": "not", "conditions": yes}), false),
            (json!({"condition": "user", "users": ["u1"]}), true),
            (json!({"condition": "user", "users": ["u2"]}), false),
            (json!({"condition": "location", "locations": ["home"]}), true),
            (json!({"condition": "location", "away": true}), false),
            (json!({"condition": "location", "target": {"entity_id": "zone.home"}}), true),
            (json!({"condition": "screen", "media_query": "(min-width: 768px) and (max-width: 1023px), (min-width: 1024px) and (max-width: 1279px)"}), true),
            (json!({"condition": "screen", "media_query": "(max-width: 767px)"}), false),
            (json!({"condition": "template", "value_template": "{{ true }}"}), false),
        ]);
        let nested = [json!({"condition": "or", "conditions": [{"condition": "sun"}, yes]}), json!({"entity": "a.b", "state": "on"})];
        assert_eq!(unknown_kinds(&nested), ["sun"]);
    }
}
