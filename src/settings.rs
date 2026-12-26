use rosebush_protocol::data_directory;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dark_mode: bool,
    /// Empty for the built-in purple, otherwise "#rrggbb".
    pub theme_seed: String,
    pub home_assistant_url: String,
    pub home_assistant_token: String,
    pub dashboard_path: String,
    /// The name of this display among Home Assistant's phone apps. Give each display its own.
    pub device_name: String,
    pub browser_mod_enabled: bool,
    pub browser_mod_browser_id: String,
    pub log_level: String,
    pub use_24_hour_mode: bool,
    /// Otherwise weeks start on Sunday.
    pub week_starts_on_monday: bool,
    /// Minutes without a touch until the display goes back to its first page. 0 for never.
    pub return_after_minutes: u32,
    /// Where it goes back to: "for-you", "today", "media", "home-control", or "app:" and the id of an app.
    pub return_to: String,
    pub do_not_disturb: bool,
    pub device_brightness: f32,
    /// Where Home Assistant last reached the voice satellite. Empty until it was added once.
    pub voice_address: String,
    pub keyboard: Keyboard,
    pub entities: Entities,
    /// What this version does not know. Before rosebush existed, its settings were here, and it
    /// still takes them over at its first start.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// The keyboard on the screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keyboard {
    pub enabled: bool,
    pub number_row: bool,
    pub borders: bool,
    pub popups: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        // A computer has a real one.
        Self { enabled: cfg!(any(target_os = "android", feature = "kiosk")), number_row: true, borders: true, popups: true }
    }
}

/// Which Home Assistant entity fills each fixed tile. Empty picks one automatically.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entities {
    pub light: String,
    pub climate: String,
    pub media_player: String,
    pub weather: String,
    pub alarm: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark_mode: true,
            theme_seed: String::new(),
            home_assistant_url: String::new(),
            home_assistant_token: String::new(),
            dashboard_path: "lovelace".into(),
            device_name: "Rosebush".into(),
            browser_mod_enabled: false,
            browser_mod_browser_id: "rosebush-display".into(),
            log_level: "info".into(),
            use_24_hour_mode: false,
            week_starts_on_monday: false,
            return_after_minutes: 2,
            return_to: "for-you".into(),
            do_not_disturb: false,
            device_brightness: 100.0,
            voice_address: String::new(),
            keyboard: Keyboard::default(),
            entities: Entities::default(),
            other: Default::default(),
        }
    }
}

impl Settings {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        rosebush_protocol::find_data_directory()?;
        let path = settings_path();
        if !path.exists() {
            let settings = Self::default();
            settings.save()?;
            return Ok(settings);
        }
        let contents = fs::read(path)?;
        let mut settings: Self = serde_json::from_slice(&contents)?;
        if !matches!(settings.log_level.as_str(), "verbose" | "info" | "error") {
            settings.log_level = "info".into();
            settings.save()?;
        }
        Ok(settings)
    }

    pub fn is_connectable(&self) -> bool {
        !self.home_assistant_url.is_empty() && !self.home_assistant_token.is_empty()
    }

    pub fn save(&self) -> Result<(), Box<dyn std::error::Error>> {
        Ok(rosebush_protocol::write_private(&settings_path(), &serde_json::to_vec_pretty(self)?)?)
    }
}

fn settings_path() -> PathBuf {
    data_directory().join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn unknown_fractions_survive() {
        let settings: Settings = serde_json::from_str(r#"{"voice": {"volume": 0.35}}"#).unwrap();
        assert_eq!(settings.other["voice"]["volume"].as_f64(), Some(0.35));
        assert!(serde_json::to_string(&settings).unwrap().contains(r#""voice":{"volume":0.35}"#));
    }

    #[test]
    fn unknown_settings_are_kept() {
        let settings: Settings = serde_json::from_str(r#"{"dark_mode": false, "voice": {"key": "k"}}"#).unwrap();
        assert_eq!(serde_json::to_value(settings).unwrap()["voice"]["key"], "k");
    }
}
