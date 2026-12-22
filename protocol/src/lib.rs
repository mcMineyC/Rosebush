//! What the display (`rosebud`) and the service behind it (`rosebush`) say to each other:
//! one JSON object per line over a unix socket. Sound never crosses it.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs;
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Goes up when old and new programs no longer understand each other.
pub const VERSION: u32 = 1;

/// From the display to the service.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// The talk button: starts listening, or stops whatever is going on.
    Tap,
    SetVoice(VoiceChoices),
    /// Answered with `Event::Devices`.
    ListDevices,
    /// The address that this display uses for Home Assistant.
    HomeAssistant { address: String },
    LogLevel { level: String },
}

/// From the service to the display. A new connection first gets `Settings`, `Voice` and recent `Log` lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    Settings(ServiceSettings),
    Voice(VoiceState),
    Devices { microphones: Vec<String>, speakers: Vec<String> },
    Notification { title: String, message: String },
    /// `time` is in seconds since 1970.
    Log { time: i64, level: String, text: String },
}

/// What someone can change on the display.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoiceChoices {
    pub enabled: bool,
    pub microphone_muted: bool,
    /// Empty to start by tapping only.
    pub wake_word: String,
    /// Sound devices by name; empty for the system's default.
    pub microphone: String,
    pub speaker: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServiceSettings {
    pub version: u32,
    pub choices: VoiceChoices,
    pub wake_words: Vec<WakeWord>,
    /// The name, port and encryption key for Home Assistant's ESPHome integration.
    pub name: String,
    pub port: u16,
    pub key: String,
    pub notification_port: u16,
    pub notification_token: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WakeWord {
    pub id: String,
    pub phrase: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoicePhase {
    #[default]
    Idle,
    Listening,
    Thinking,
    Speaking,
    Ringing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoiceState {
    pub phase: VoicePhase,
    pub heard: String,
    pub reply: String,
    /// A problem or hint.
    pub note: String,
    /// Whether Home Assistant uses this display as a satellite.
    pub connected: bool,
}

pub fn to_line(message: &impl Serialize) -> String {
    let mut line = serde_json::to_string(message).expect("messages are plain data");
    line.push('\n');
    line
}

pub fn from_line<T: DeserializeOwned>(line: &str) -> Result<T> {
    serde_json::from_str(line).map_err(|error| Error::new(ErrorKind::InvalidData, error))
}

/// Where both programs keep their files.
pub fn data_directory() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("rosebush")
}

/// The socket has a folder of its own that only its owner may enter.
pub fn socket_path(data: &Path) -> PathBuf {
    data.join("run/rosebush.sock")
}

/// Replaces a file in one step. Only its owner can read it.
pub fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&temporary)?.write_all(contents)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
    fs::rename(temporary, path)
}

/// Error text without the address, which can carry an access key.
pub fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text = cause.to_string();
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_fit_on_one_line_and_survive_it() {
        let state = VoiceState { phase: VoicePhase::Speaking, reply: "Two\nlines “quoted”".into(), ..Default::default() };
        let line = to_line(&Event::Voice(state.clone()));
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(from_line::<Event>(&line).unwrap(), Event::Voice(state));
        assert_eq!(to_line(&Request::Tap), "{\"type\":\"tap\"}\n");
        assert!(from_line::<Request>("{\"type\":\"unheard-of\"}").is_err());
    }
}
