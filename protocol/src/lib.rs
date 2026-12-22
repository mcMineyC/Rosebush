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
    SetPlayer(PlayerChoices),
    SetVolumes(Volumes),
    /// Plays the notification sound.
    Chime,
    /// Opens or closes the page where a phone can upload a notification sound. Answered with `Event::Upload`.
    Upload { open: bool },
    /// Goes back to the built-in notification sound.
    ResetSound,
    /// For whatever plays in the Sendspin group of this display.
    Playback { command: PlaybackCommand },
}

/// From the service to the display. A new connection first gets `Settings`, `Voice`, `Playback` and recent `Log` lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    Settings(ServiceSettings),
    Voice(VoiceState),
    Playback(PlaybackState),
    Devices { microphones: Vec<String>, speakers: Vec<String> },
    /// The address of the upload page, or empty when it is closed. `problem` says why it could not open.
    Upload { address: String, problem: String },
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
    #[serde(default)]
    pub player: PlayerChoices,
    #[serde(default)]
    pub volumes: Volumes,
    /// The name of the uploaded notification sound, or empty for the built-in one.
    #[serde(default)]
    pub notification_sound: String,
}

/// How loud each kind of sound is, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Volumes {
    /// Music: Sendspin, and what Home Assistant plays on this display.
    pub media: u8,
    /// Replies, announcements and timers.
    pub assistant: u8,
    pub notification: u8,
}

/// The Sendspin player, as someone can set it on the display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerChoices {
    pub enabled: bool,
    /// How much later than the sound output the speaker is heard, in milliseconds.
    pub delay: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackCommand {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    /// Seconds from the start of the track.
    Seek(f32),
}

/// What plays through Sendspin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    /// The name of the connected server, or empty.
    pub server: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds into the track at the moment `measured`, in milliseconds since 1970.
    pub position: f64,
    pub measured: i64,
    /// Track seconds per second.
    pub speed: f64,
    /// In seconds; 0 if unknown or endless.
    pub length: f64,
    pub muted: bool,
    pub colours: Colours,
}

impl PlaybackState {
    /// Whether a track is there, playing or paused.
    pub fn has_track(&self) -> bool {
        self.playing || !self.title.is_empty()
    }

    /// Seconds into the track at `now`, in milliseconds since 1970.
    pub fn position_at(&self, now: i64) -> f64 {
        let position = if self.playing { self.position + (now - self.measured) as f64 / 1000. * self.speed } else { self.position };
        position.clamp(0., if self.length > 0. { self.length } else { f64::MAX })
    }
}

/// Red, green and blue.
pub type Rgb = [u8; 3];

/// Colours that suit the music. The server guarantees readable contrast between a background
/// and white (dark) or black (light) text, and between a background and its `on` colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Colours {
    pub background_dark: Option<Rgb>,
    pub background_light: Option<Rgb>,
    pub on_dark: Option<Rgb>,
    pub on_light: Option<Rgb>,
    pub primary: Option<Rgb>,
    pub accent: Option<Rgb>,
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
        for command in [PlaybackCommand::Pause, PlaybackCommand::Seek(12.5)] {
            let request = Request::Playback { command };
            assert_eq!(from_line::<Request>(&to_line(&request)).unwrap(), request);
        }
        assert_eq!(to_line(&Request::Tap), "{\"type\":\"tap\"}\n");
        assert!(from_line::<Request>("{\"type\":\"unheard-of\"}").is_err());
    }

    #[test]
    fn position_runs_on_while_playing_and_stops_at_the_end() {
        let mut state = PlaybackState { playing: true, position: 10., measured: 1000, speed: 1., length: 60., ..Default::default() };
        assert_eq!((state.position_at(6000), state.position_at(100_000)), (15., 60.));
        state.length = 0.;
        assert_eq!(state.position_at(101_000), 110.);
        state.playing = false;
        assert_eq!(state.position_at(101_000), 10.);
    }
}
