//! The service's own settings, in `daemon.json`. Nobody else writes that file.
pub use crate::sendspin::SendspinSettings;
pub use crate::voice::VoiceSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Result;
use std::path::Path;

const FILE: &str = "daemon.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub voice: VoiceSettings,
    pub sendspin: SendspinSettings,
    pub notification_port: u16,
    pub notification_api_token: String,
    pub notification_volume: f32,
    /// The name of the uploaded sound, or empty for the built-in one.
    pub notification_sound: String,
    /// For the page that takes a sound from a phone. It is open only while the display shows its code.
    pub upload_port: u16,
    /// The display passes these on.
    pub home_assistant_url: String,
    pub log_level: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            voice: VoiceSettings::default(),
            sendspin: SendspinSettings::default(),
            notification_port: 8124,
            notification_api_token: uuid::Uuid::new_v4().simple().to_string(),
            notification_volume: 0.7,
            notification_sound: String::new(),
            upload_port: 8125,
            home_assistant_url: String::new(),
            log_level: "info".into(),
        }
    }
}

impl Settings {
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join(FILE);
        // The first start takes over what the display kept in its file before the service existed:
        // Home Assistant knows this device by its address and key.
        let first = !path.exists();
        let source = if first { folder.join("settings.json") } else { path };
        let mut stored: Value = if source.exists() { serde_json::from_slice(&std::fs::read(source)?)? } else { Value::Object(Default::default()) };
        // There used to be one volume for everything. Nothing should get louder by itself.
        if let Some(volume) = stored.pointer("/voice/volume").cloned() {
            if stored["voice"].get("media_volume").is_none() {
                stored["voice"]["media_volume"] = volume.clone();
            }
            if stored.get("notification_volume").is_none() {
                stored["notification_volume"] = volume;
            }
        }
        let mut settings: Self = serde_json::from_value(stored)?;
        if settings.notification_api_token.is_empty() {
            settings.notification_api_token = Self::default().notification_api_token;
        }
        // Saving also keeps an address, key or token that was made up just now.
        settings.save(folder)?;
        Ok(settings)
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        rosebush_protocol::write_private(&folder.join(FILE), &serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_start_takes_over_the_old_settings_once() {
        let folder = std::env::temp_dir().join(format!("rosebush-settings-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let old = serde_json::json!({"dark_mode": true, "notification_port": 9000, "notification_api_token": "t", "voice": {"key": "k", "mac": "02:00:00:00:00:01", "wake_word": "alexa", "volume": 0.2}});
        std::fs::write(folder.join("settings.json"), old.to_string()).unwrap();
        let settings = Settings::load(&folder).unwrap();
        assert_eq!((settings.voice.key.as_str(), settings.voice.mac.as_str(), settings.voice.wake_word.as_str()), ("k", "02:00:00:00:00:01", "alexa"));
        assert_eq!((settings.notification_port, settings.notification_api_token.as_str()), (9000, "t"));
        assert_eq!((settings.voice.volume, settings.voice.media_volume, settings.notification_volume), (0.2, 0.2, 0.2));
        std::fs::write(folder.join("settings.json"), "{}").unwrap();
        assert_eq!(Settings::load(&folder).unwrap(), settings);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn made_up_identity_stays_the_same() {
        let folder = std::env::temp_dir().join(format!("rosebush-identity-{}", std::process::id()));
        assert_eq!(Settings::load(&folder).unwrap(), Settings::load(&folder).unwrap());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
