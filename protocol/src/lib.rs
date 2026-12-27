//! What the display (`rosebud`) and the service behind it (`rosebush`) say to each other:
//! one JSON object per line over a unix socket. The sound of videos has a socket of its own.
pub mod apps;

use apps::{AppCommand, AppInfo, DialogRequest, Node};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs;
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Goes up when old and new programs no longer understand each other.
pub const VERSION: u32 = 9;

/// The files that can be a notification sound.
pub const SOUND_EXTENSIONS: [&str; 5] = ["mp3", "m4a", "wav", "flac", "ogg"];

/// From the display to the service.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// The talk button: starts listening, or stops whatever is going on.
    Tap,
    /// Whoever is speaking has finished: Home Assistant answers what it has heard so far.
    EndOfSpeech,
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
    /// Copies this file as the notification sound. If that fails, `Event::Upload` says why.
    ChooseSound { path: String },
    /// Goes back to the built-in notification sound.
    ResetSound,
    /// For whatever plays in the Sendspin group of this display.
    Playback { command: PlaybackCommand },
    App { app: String, command: AppCommand },
    /// Moves all data into a folder "Rosebush" in this one, or back to the usual place if it is empty.
    /// Answered with `Event::DataMoved`. Then the service starts anew.
    MoveData { folder: String },
}

/// From the service to the display. A new connection first gets `Settings`, `Voice`, `Playback`, `Cover` and recent `Log` lines,
/// then `Apps` with their views and open dialogs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    Settings(ServiceSettings),
    Voice(VoiceState),
    Playback(PlaybackState),
    /// Someone asked for this by voice, for the player on the screen.
    Control { command: PlaybackCommand },
    /// The same for the volume: of that player if it is what plays, or else of this display.
    ChangeVolume { change: VolumeChange },
    /// Someone asked by voice to see this.
    Open { screen: Screen },
    /// The cover of what plays through Sendspin, as a JPEG or PNG file. Empty for none.
    Cover {
        #[serde(with = "base64_text")]
        image: Vec<u8>,
    },
    Devices { microphones: Vec<String>, speakers: Vec<String> },
    /// The address of the upload page, or empty when it is closed. `problem` says why it could not open.
    Upload { address: String, problem: String },
    /// All that are installed, by name.
    Apps { apps: Vec<AppInfo> },
    /// What an app shows on its screen or in a widget. `None` when it has stopped.
    AppView { app: String, view: String, root: Option<Node> },
    /// For the exported globals in an app's Slint files: some of the properties of one of them.
    AppProperties { app: String, global: String, values: serde_json::Map<String, serde_json::Value> },
    AppDialog { app: String, dialog: DialogRequest },
    /// Nobody waits for the answer any more.
    AppDialogClosed { app: String, dialog: u64 },
    /// Without a message, takes back the one with this tag.
    AppNotification { title: String, message: String, tag: String },
    /// Without a problem, `data_directory` is another one now.
    DataMoved { problem: String },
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
    /// Identifies this display's device in Home Assistant.
    #[serde(default)]
    pub mac: String,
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VolumeChange {
    /// In percent, as `By`.
    To(u8),
    By(i16),
}

impl VolumeChange {
    pub fn apply(self, volume: u8) -> u8 {
        match self {
            Self::To(volume) => volume.min(100),
            Self::By(amount) => (i16::from(volume) + amount).clamp(0, 100) as u8,
        }
    }
}

/// A place on the display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Screen {
    ForYou,
    Today,
    Media,
    HomeControl,
    Apps,
    Settings,
    /// Without a view, the one from last time.
    Calendar(Option<CalendarView>),
    /// By its id.
    App(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CalendarView {
    Month,
    Week,
    Day,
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
    Repeat(Repeat),
    Shuffle(bool),
}

impl PlaybackCommand {
    /// What Sendspin calls it, as in `PlaybackState::commands`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Seek(_) => "seek",
            Self::Repeat(Repeat::Off) => "repeat_off",
            Self::Repeat(Repeat::One) => "repeat_one",
            Self::Repeat(Repeat::All) => "repeat_all",
            Self::Shuffle(true) => "shuffle",
            Self::Shuffle(false) => "unshuffle",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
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
    /// The web address of the cover, or empty.
    pub artwork: String,
    pub repeat: Repeat,
    pub shuffle: bool,
    /// What the server accepts at the moment, by `PlaybackCommand::name`.
    pub commands: Vec<String>,
}

impl PlaybackState {
    /// Whether a track is there, playing or paused.
    pub fn has_track(&self) -> bool {
        self.playing || !self.title.is_empty()
    }

    /// The command to send for this one, or `None` if the player cannot do it. One that cannot repeat all tracks may repeat one.
    pub fn accepted(&self, command: PlaybackCommand) -> Option<PlaybackCommand> {
        let accepts = |command: &PlaybackCommand| self.commands.iter().any(|name| name == command.name());
        match command {
            PlaybackCommand::Repeat(Repeat::All) => [command, PlaybackCommand::Repeat(Repeat::One)].into_iter().find(accepts),
            PlaybackCommand::Repeat(_) | PlaybackCommand::Shuffle(_) => Some(command).filter(accepts),
            _ => Some(command),
        }
    }

    /// Seconds into the track at `now`, in milliseconds since 1970.
    pub fn position_at(&self, now: i64) -> f64 {
        let position = if self.playing { self.position + (now - self.measured) as f64 / 1000. * self.speed } else { self.position };
        position.clamp(0., if self.length > 0. { self.length } else { f64::MAX })
    }
}

/// Red, green and blue.
pub type Rgb = [u8; 3];

/// Colours that suit the music. Nothing shows them yet; they are meant for lamps. The server guarantees readable contrast between a background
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
    /// Listens for an app, not for the assistant.
    Dictating,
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

/// Bytes as text, because a JSON list of numbers is several times as long.
mod base64_text {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

pub fn to_line(message: &impl Serialize) -> String {
    let mut line = serde_json::to_string(message).expect("messages are plain data");
    line.push('\n');
    line
}

pub fn from_line<T: DeserializeOwned>(line: &str) -> Result<T> {
    // Not in one step: with serde_json's "arbitrary_precision", which the Sendspin library turns on,
    // that fails for tagged enums with fractions.
    serde_json::from_str(line).and_then(serde_json::from_value).map_err(|error| Error::new(ErrorKind::InvalidData, error))
}

/// Where both programs keep their files: the folder that someone chose in Settings, or the usual one.
pub fn data_directory() -> PathBuf {
    let home = home_directory();
    chosen_directory(&home).unwrap_or(home)
}

/// As `data_directory`, but fails if someone chose a folder that is not there, perhaps because its disk is missing.
/// Going on would start with empty settings and a new identity.
pub fn find_data_directory() -> Result<PathBuf> {
    let home = home_directory();
    match chosen_directory(&home) {
        // An empty folder can be what is left where a disk belongs.
        Some(chosen) if !chosen.join("daemon.json").is_file() => {
            Err(Error::new(ErrorKind::NotFound, format!("Rosebush's data should be in {}, but it is not there. Connect its disk, or delete {} to start anew", chosen.display(), location_file(&home).display())))
        }
        Some(chosen) => Ok(chosen),
        None => Ok(home),
    }
}

/// Says in `home_directory` where the data is, if it is elsewhere.
pub fn location_file(home: &Path) -> PathBuf {
    home.join("location")
}

fn chosen_directory(home: &Path) -> Option<PathBuf> {
    let written = fs::read_to_string(location_file(home)).ok()?;
    Some(PathBuf::from(written.trim_end_matches('\n'))).filter(|folder| folder.is_absolute())
}

/// The usual folder. The sockets are always here, because not every disk can hold them.
pub fn home_directory() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("rosebush")
}

/// The socket has a folder of its own that only its owner may enter.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join("run/rosebush.sock")
}

/// Takes the sound of one video for each connection: signed 16-bit samples in the byte order of the computer, `FILM_RATE` a second for
/// each of two channels, as they should be heard. `rosebush` closes the connection when other music takes the place of the video.
pub fn film_socket_path(home: &Path) -> PathBuf {
    home.join("run/film.sock")
}

pub const FILM_RATE: u32 = 48_000;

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
    fn the_data_can_be_elsewhere() {
        let home = std::env::temp_dir().join(format!("rosebush-location-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        assert_eq!(chosen_directory(&home), None);
        for (written, read) in [("/media/My disk/Rosebush\n", Some("/media/My disk/Rosebush")), ("relative", None), ("", None)] {
            fs::write(location_file(&home), written).unwrap();
            assert_eq!(chosen_directory(&home), read.map(PathBuf::from), "{written}");
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn covers_survive() {
        let cover = Event::Cover { image: (0..=255).collect() };
        assert_eq!(from_line::<Event>(&to_line(&cover)).unwrap(), cover);
    }

    #[test]
    fn fractions_survive() {
        let state = PlaybackState { position: 86.137, speed: 1., ..Default::default() };
        let Event::Playback(read) = from_line(&to_line(&Event::Playback(state.clone()))).unwrap() else { panic!("another event") };
        assert_eq!(read, state);
    }

    #[test]
    fn messages_fit_on_one_line_and_survive_it() {
        let state = VoiceState { phase: VoicePhase::Speaking, reply: "Two\nlines “quoted”".into(), ..Default::default() };
        let line = to_line(&Event::Voice(state.clone()));
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(from_line::<Event>(&line).unwrap(), Event::Voice(state));
        for command in [PlaybackCommand::Pause, PlaybackCommand::Seek(12.5), PlaybackCommand::Repeat(Repeat::One)] {
            let request = Request::Playback { command };
            assert_eq!(from_line::<Request>(&to_line(&request)).unwrap(), request);
        }
        assert_eq!(to_line(&Request::Tap), "{\"type\":\"tap\"}\n");
        assert!(from_line::<Request>("{\"type\":\"unheard-of\"}").is_err());
    }

    #[test]
    fn players_get_only_what_they_can_do() {
        use PlaybackCommand::{Next, Repeat as Loop, Shuffle};
        let state = PlaybackState { commands: vec!["repeat_one".into(), "shuffle".into()], ..Default::default() };
        assert_eq!((state.accepted(Loop(Repeat::All)), state.accepted(Loop(Repeat::Off))), (Some(Loop(Repeat::One)), None));
        assert_eq!((state.accepted(Shuffle(true)), state.accepted(Shuffle(false)), state.accepted(Next)), (Some(Shuffle(true)), None, Some(Next)));
        assert_eq!((VolumeChange::By(-30).apply(20), VolumeChange::By(30).apply(90), VolumeChange::To(40).apply(90)), (0, 100, 40));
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
