//! Receives notifications the way Home Assistant's own phone apps do: this display registers with the
//! `mobile_app` integration and keeps a push channel open on the websocket. Nothing has to be installed
//! in Home Assistant, and it never has to reach this device.
use crate::home_assistant::{Client, Session};
use rosebush_protocol::{data_directory, write_private};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

/// What Home Assistant knows this display by, in `companion.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Registration {
    /// Stays the same, so that registering again replaces the old entry.
    device_id: String,
    webhook_id: String,
    name: String,
}

#[derive(Debug, PartialEq)]
pub enum Push {
    Show { title: String, message: String, tag: String },
    /// Takes back the notification with this tag.
    Clear { tag: String },
}

/// The action that sends to this display.
pub fn action(name: &str) -> String {
    let words: Vec<_> = name.split(|letter: char| !letter.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    format!("notify.mobile_app_{}", words.join("_").to_lowercase())
}

/// Opens the push channel, and registers first where needed. Returns the id that its events carry.
/// The inner error is Home Assistant's refusal; the connection is still good.
pub fn open_channel(session: &mut Session, client: &Client, name: &str) -> Result<Result<u64, String>, String> {
    let mut known = load();
    if !known.webhook_id.is_empty() && known.name == name {
        let id = session.next_id();
        match session.call(channel(&known.webhook_id))? {
            Ok(_) => return Ok(Ok(id)),
            // Someone deleted this display there, or it is another Home Assistant.
            Err(error) => log::info!("Registering for notifications again: {error}"),
        }
    }
    if known.device_id.is_empty() {
        known.device_id = uuid::Uuid::new_v4().simple().to_string();
    }
    known.webhook_id = match client.register_app(&known.device_id, name) {
        Ok(webhook) => webhook,
        Err(error) => return Ok(Err(error)),
    };
    known.name = name.to_owned();
    let saved = serde_json::to_vec_pretty(&known).map_err(|error| error.to_string())?;
    if let Err(error) = write_private(&path(), &saved) {
        log::error!("Could not save the registration for notifications: {error}");
    }
    let id = session.next_id();
    Ok(session.call(channel(&known.webhook_id))?.map(|_| id))
}

fn channel(webhook: &str) -> Value {
    json!({"type": "mobile_app/push_notification_channel", "webhook_id": webhook})
}

fn load() -> Registration {
    std::fs::read(path()).ok().and_then(|contents| serde_json::from_slice(&contents).ok()).unwrap_or_default()
}

fn path() -> PathBuf {
    data_directory().join("companion.json")
}

/// `None` for the messages that steer a phone.
pub fn parse(event: &Value) -> Option<Push> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let (title, message, tag) = (text(&event["title"]), text(&event["message"]), text(&event["data"]["tag"]));
    match message.as_str() {
        "clear_notification" => Some(Push::Clear { tag }),
        "" | "request_location_update" | "clear_badge" | "delete_alert" | "update_complications" | "update_widgets" | "TTS" => None,
        command if command.starts_with("command_") => None,
        _ => Some(Push::Show { title: if title.is_empty() { "Home Assistant".into() } else { title }, message, tag }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_are_told_from_commands() {
        let show = |title: &str, tag: &str| Some(Push::Show { title: title.into(), message: "Opened".into(), tag: tag.into() });
        assert_eq!(parse(&json!({"message": "Opened"})), show("Home Assistant", ""));
        assert_eq!(parse(&json!({"title": "Door", "message": "Opened", "data": {"tag": "door"}})), show("Door", "door"));
        assert_eq!(parse(&json!({"message": "clear_notification", "data": {"tag": "door"}})), Some(Push::Clear { tag: "door".into() }));
        assert_eq!(parse(&json!({"message": "command_screen_on"})), None);
        assert_eq!(action("Rosebush (Hall 2)"), "notify.mobile_app_rosebush_hall_2");
    }
}
