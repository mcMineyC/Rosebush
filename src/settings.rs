use crate::voice::VoiceSettings;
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
    pub browser_mod_enabled: bool,
    pub browser_mod_browser_id: String,
    pub notification_api_token: String,
    pub notification_port: u16,
    pub log_level: String,
    pub use_24_hour_mode: bool,
    pub do_not_disturb: bool,
    pub device_brightness: f32,
    pub entities: Entities,
    pub voice: VoiceSettings,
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
    pub routine: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark_mode: true,
            theme_seed: String::new(),
            home_assistant_url: String::new(),
            home_assistant_token: String::new(),
            dashboard_path: "lovelace".into(),
            browser_mod_enabled: false,
            browser_mod_browser_id: "rosebush-display".into(),
            notification_api_token: uuid::Uuid::new_v4().simple().to_string(),
            notification_port: 8124,
            log_level: "info".into(),
            use_24_hour_mode: false,
            do_not_disturb: false,
            device_brightness: 100.0,
            entities: Entities::default(),
            voice: VoiceSettings::default(),
        }
    }
}

impl Settings {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let path = settings_path();
        if !path.exists() {
            let settings = Self::default();
            settings.save()?;
            return Ok(settings);
        }
        let contents = fs::read(path)?;
        let stored: serde_json::Value = serde_json::from_slice(&contents)?;
        let mut settings: Self = serde_json::from_value(stored.clone())?;
        if stored
            .get("notification_api_token")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
        {
            settings.notification_api_token = uuid::Uuid::new_v4().simple().to_string();
            settings.save()?;
        }
        // Settings from before the voice satellite get their made-up address and key now; both must stay the same.
        if stored.pointer("/voice/key").is_none() || stored.pointer("/voice/mac").is_none() {
            settings.save()?;
        }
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
        let path = settings_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        let serialized = serde_json::to_vec_pretty(self)?;
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        options.open(&temporary)?.write_all(&serialized)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(temporary, path)?;
        Ok(())
    }
}

fn settings_path() -> PathBuf {
    data_directory().join("settings.json")
}

pub(crate) fn data_directory() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("rosebush")
}
