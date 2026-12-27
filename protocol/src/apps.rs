//! Apps that someone drops in: what is in their manifest, what they and `rosebush` say to each other,
//! and what the display hears of them. `docs/apps.md` explains it to the people who write apps.
use crate::{PlaybackCommand, Volumes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Goes up when apps written for an older one no longer work.
pub const API: u32 = 1;
/// The name of an app's own screen among its views. Widgets go by their ids.
pub const MAIN_VIEW: &str = "main";
/// What an app shows in Settings. It comes from its programs only.
pub const SETTINGS_VIEW: &str = "settings";
/// A view with more parts than this is refused.
pub const MAX_NODES: usize = 600;
const MAX_DEPTH: usize = 24;

/// Where zip files are dropped.
pub fn drop_folder(data: &Path) -> PathBuf {
    data.join("apps/drop")
}

/// Files that all apps share.
pub fn shared_folder(data: &Path) -> PathBuf {
    data.join("files")
}

/// Where the apps connect. It lies in the same private folder as the display's socket.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join("run/apps.sock")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    /// Read and control Home Assistant.
    Home,
    /// Offer entities of its own to Home Assistant.
    Entities,
    /// Play sound, show up as what plays now, and speak.
    Audio,
    /// Change the volumes.
    Volume,
    /// Hear someone speak, and only after asking on the screen.
    Microphone,
    /// Get what someone tells the assistant if it fits one of the app's sentences. Home Assistant does not act on it then.
    VoiceCommands,
    Notifications,
    /// Use USB, GPIO, I2C, SPI and serial ports. Rosebush only tells the person about it: programs open those by themselves.
    Hardware,
    /// Use the network. Only told to the person as well.
    Network,
}

impl Permission {
    /// What the person reads before allowing it.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Home => "Read and control Home Assistant",
            Self::Entities => "Add its own controls to Home Assistant",
            Self::Audio => "Play sound and speak",
            Self::Volume => "Change the volume",
            Self::Microphone => "Listen when it asks you to speak",
            Self::VoiceCommands => "Answer voice commands in place of Home Assistant",
            Self::Notifications => "Send notifications",
            Self::Hardware => "Use USB, GPIO and other hardware",
            Self::Network => "Use the network",
        }
    }
}

/// `manifest.json` in the zip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// The `API` that it was written for.
    pub api: u32,
    #[serde(default)]
    pub description: String,
    /// A PNG, JPEG or WebP file in the zip.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub daemons: Vec<DaemonEntry>,
    #[serde(default)]
    pub widgets: Vec<WidgetEntry>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// Views that the app draws with Slint files of its own, "main" or by the ids of widgets.
    /// All others come from its programs with `AppRequest::Show`.
    #[serde(default)]
    pub views: BTreeMap<String, SlintView>,
    #[serde(default)]
    pub display: Display,
    /// It is an alarm clock, and carries out Rosebush's own voice commands for alarms.
    #[serde(default)]
    pub alarms: bool,
}

/// How the app's own screen starts. The person can still change it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Display {
    /// Fills the whole screen as soon as someone opens it.
    pub full_screen: bool,
    /// Without it, the app has that room as well. The bar comes back for a moment when someone touches the upper edge.
    pub title_bar: bool,
}

impl Default for Display {
    fn default() -> Self {
        Self { full_screen: false, title_bar: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SlintView {
    /// In the zip.
    pub file: String,
    /// The exported component in it.
    pub component: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonEntry {
    pub name: String,
    /// The program and its arguments for each platform, such as "linux-aarch64", or "any".
    pub run: BTreeMap<String, Vec<String>>,
}

impl DaemonEntry {
    pub fn command(&self, platform: &str) -> Option<&[String]> {
        self.run.get(platform).or_else(|| self.run.get("any")).filter(|command| !command.is_empty()).map(Vec::as_slice)
    }
}

/// This computer, as manifests call it.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetSize {
    /// A third of the width of the screen.
    #[default]
    Small,
    /// Two thirds.
    Medium,
    /// All of it.
    Large,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WidgetEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: WidgetSize,
}

impl Manifest {
    /// What is wrong with it, in words for whoever made the app.
    pub fn check(&self) -> Result<(), String> {
        let is_id = |id: &str| (2..=64).contains(&id.len()) && id.starts_with(|first: char| first.is_ascii_lowercase()) && id.chars().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || ".-_".contains(letter));
        if !is_id(&self.id) || self.id.contains("..") {
            return Err("\"id\" needs 2 to 64 small letters, digits, dots, dashes or underscores, and starts with a letter".into());
        }
        if self.name.trim().is_empty() || self.version.trim().is_empty() {
            return Err("\"name\" and \"version\" cannot be empty".into());
        }
        if self.api != API {
            return Err(format!("it was made for version {} of the app interface, and this is version {API}", self.api));
        }
        if self.daemons.is_empty() {
            return Err("\"daemons\" needs at least one program".into());
        }
        if let Some(widget) = self.widgets.iter().find(|widget| !is_id(&widget.id) || [MAIN_VIEW, SETTINGS_VIEW].contains(&widget.id.as_str())) {
            return Err(format!("\"{}\" cannot be the id of a widget", widget.id));
        }
        for (name, view) in &self.views {
            if name != MAIN_VIEW && !self.widgets.iter().any(|widget| widget.id == *name) {
                return Err(format!("\"views\" has \"{name}\", which is neither \"{MAIN_VIEW}\" nor a widget"));
            }
            // It becomes part of a Slint file.
            let is_component = view.component.starts_with(|first: char| first.is_ascii_alphabetic()) && view.component.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_".contains(letter));
            if !is_component || !view.file.ends_with(".slint") || view.file.contains(['"', '\\', '\n']) {
                return Err(format!("the view \"{name}\" needs a .slint file and the name of a component in it"));
            }
        }
        Ok(())
    }
}

/// One part of a view. Which of the fields matter depends on `kind`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    #[serde(rename = "type")]
    pub kind: Kind,
    /// Comes back with what someone does to it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// A second, quieter line.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// By Home Assistant's names, such as "mdi:leaf".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// "display", "headline", "title", "body" or "label" for text; "filled", "tonal", "outlined" or "text" for buttons.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub style: String,
    /// A role in the colour scheme, such as "primary" or "tertiary-container", never a colour itself.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// "start", "center" or "end".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub align: String,
    /// A picture: a file in the app's folder or its data folder. For a "video" also an address.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub src: String,
    /// What people can do with a "video". Without any, it has no controls at all.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<Control>,
    /// Whether a "video" plays. People can change this and the next two as well, so they matter only when the app changes them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playing: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// In seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<f32>,
    /// A "video" that begins again at its end.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repeat: bool,
    /// A "video" that happens now, such as a camera.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub on: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// What a "choice" offers. `text` is the chosen one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// Its share of the space that is left over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    /// For a "grid".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Column,
    Row,
    Grid,
    Card,
    Spacer,
    Divider,
    Text,
    Icon,
    Image,
    Button,
    IconButton,
    Switch,
    Slider,
    TextField,
    Choice,
    Tile,
    LevelTile,
    ListItem,
    Progress,
    /// Shows `text`, such as an address, for the camera of a phone.
    QrCode,
    /// Plays the film in `src`.
    Video,
}

/// A part of the bar at the bottom of a "video".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Control {
    Play,
    /// A slider for the position.
    Seek,
    /// The position and the length in numbers.
    Time,
    Sound,
    FullScreen,
}

/// Whether a "video" plays this from the network. Everything else is a file.
pub fn is_video_address(src: &str) -> bool {
    ["http://", "https://", "rtsp://", "rtsps://"].iter().any(|start| src.starts_with(start))
}

impl Node {
    fn measure(&self, depth: usize) -> Result<usize, String> {
        if depth > MAX_DEPTH {
            return Err(format!("A view can be nested {MAX_DEPTH} deep at most"));
        }
        self.children.iter().try_fold(1 + self.options.len(), |sum, child| Ok(sum + child.measure(depth + 1)?))
    }

    pub fn check(&self) -> Result<(), String> {
        match self.measure(1)? {
            count if count > MAX_NODES => Err(format!("A view can have {MAX_NODES} parts at most, and this one has {count}")),
            _ => self.check_videos(),
        }
    }

    /// The display knows a video by its id, so that it goes on when the view is shown again.
    fn check_videos(&self) -> Result<(), String> {
        fn collect<'a>(node: &'a Node, ids: &mut Vec<&'a str>) -> Result<(), String> {
            if node.kind == Kind::Video {
                if node.id.is_empty() {
                    return Err("A video needs an \"id\"".into());
                }
                if ids.contains(&node.id.as_str()) {
                    return Err(format!("Two videos have the id \"{}\"", node.id));
                }
                ids.push(&node.id);
            }
            node.children.iter().try_for_each(|child| collect(child, ids))
        }
        collect(self, &mut Vec::new())
    }

    pub fn visit(&mut self, change: &mut impl FnMut(&mut Node)) {
        change(self);
        self.children.iter_mut().for_each(|child| child.visit(change));
    }
}

/// An app's entity in Home Assistant.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entity {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: EntityKind,
    pub icon: String,
    pub unit: String,
    /// Home Assistant's "device_class", such as "temperature".
    pub class: String,
    pub decimals: u8,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub options: Vec<String>,
    /// True or false, a number or a text, whatever fits `kind`. Null while unknown.
    pub state: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntityKind {
    #[default]
    Sensor,
    BinarySensor,
    TextSensor,
    Switch,
    Number,
    Select,
    Button,
}

/// What an app sends. A line may carry a "ref" beside these; then an answer or a failure carries it too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AppRequest {
    /// The first line, with what is in `ROSEBUSH_TOKEN`.
    Hello { token: String },
    /// Shows this in the app's screen, in one of its widgets or in Settings. Takes the place of what was there.
    Show { #[serde(default = "main_view")] view: String, root: Node },
    /// Sets properties of an exported global in the app's Slint files, for all of its views.
    SetProperties { global: String, values: serde_json::Map<String, Value> },
    /// Answered with the states, now and at every change. A name can end in "*".
    WatchStates { entities: Vec<String> },
    CallService { domain: String, service: String, #[serde(default)] data: Value },
    /// Plays a file of the app's, a shared one or an address. With `repeat`, over and over until something stops it.
    Play { source: String, #[serde(default)] repeat: bool, #[serde(default)] title: String, #[serde(default)] artist: String, #[serde(default)] album: String, #[serde(default)] cover: String },
    /// Pauses, resumes or stops what `Play` started.
    ControlPlayback { command: PlaybackCommand },
    /// For an app that makes its sound elsewhere, but is what plays now. Without `track`, it no longer is.
    NowPlaying { track: Option<Track> },
    GetVolumes,
    /// In percent. Those left out stay as they are.
    SetVolumes { media: Option<u8>, assistant: Option<u8>, notification: Option<u8> },
    /// Says this with the voice of the assistant.
    Speak { text: String },
    /// Listens to one sentence. Answered with its text.
    Transcribe,
    /// Sentences that are for this app when someone says them to the assistant, in the syntax of Rhasspy. Takes the place of
    /// earlier ones, and lasts as long as the app is connected. `slots` has the values for names such as "$room".
    SetVoiceCommands { sentences: String, #[serde(default)] slots: BTreeMap<String, Vec<String>>, #[serde(default)] strip: Strip },
    Notify { #[serde(default)] title: String, message: String, #[serde(default)] tag: String },
    ClearNotification { tag: String },
    /// Asks something. Answered with the button, and the text if there is a field.
    /// With `time`, it asks for a time, on the face of a clock, and the text is like "07:05".
    /// With `file`, it asks for a file on this computer, and the text is its whole path.
    /// With `alert`, it fills the screen, comes before all other questions, and only its buttons close it.
    /// With `qr`, it shows this text or address as a QR code.
    Dialog { title: String, #[serde(default)] text: String, #[serde(default)] buttons: Vec<String>, field: Option<Field>, time: Option<DayTime>, file: Option<FileFilter>, #[serde(default)] alert: bool, #[serde(default)] qr: String },
    /// Closes the app's dialog, as if someone had done it.
    CloseDialog,
    /// Opens a page for browsers in the same network. Answered with its number and address, which belongs into a QR code.
    OpenPage(PageRequest),
    ClosePage { page: u64 },
    /// What the browser gets for an `AppEvent::PageMessage`: `result`, or `error` if there is one.
    AnswerPage { call: u64, #[serde(default)] result: Value, #[serde(default)] error: String },
    /// All entities at once. Those of an earlier list that are missing disappear from Home Assistant.
    SetEntities { entities: Vec<Entity> },
    SetState { entity: String, state: Value },
}

/// Which words of a voice command do not matter, wherever they are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Strip {
    /// None, or the usual ones such as "please" and "the".
    Usual(bool),
    /// These words and phrases.
    Words(Vec<String>),
}

impl Default for Strip {
    fn default() -> Self {
        Self::Usual(false)
    }
}

fn main_view() -> String {
    MAIN_VIEW.into()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub password: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageRequest {
    /// An HTML file of the app's. If it is in a folder of its own, the browser gets the other files there too.
    /// Without one, Rosebush's own page asks for a file, with the title, text and extensions from here.
    pub source: String,
    pub title: String,
    pub text: String,
    /// What the names of the files end in, such as "mp3". Empty for all files.
    pub extensions: Vec<String>,
    /// It closes when nobody has used it for this long.
    pub minutes: u32,
}

impl Default for PageRequest {
    fn default() -> Self {
        Self { source: String::new(), title: "Send a file".into(), text: String::new(), extensions: Vec::new(), minutes: 10 }
    }
}

/// A file from a browser.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PageFile {
    /// As the browser calls it, but without folders.
    pub name: String,
    /// Where it is until the app has answered. The app moves or copies it if it wants to keep it.
    pub path: String,
    pub size: u64,
}

/// Which files someone can choose.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileFilter {
    /// What their names end in, such as "mp3". Empty for all files.
    pub extensions: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTime {
    /// From 0 to 23.
    pub hour: u8,
    pub minute: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: String,
    pub playing: bool,
    /// In seconds.
    pub position: f64,
    pub length: f64,
}

/// How the person wants to read times and calendars, as chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Format {
    pub use_24_hour: bool,
    pub week_starts_on_monday: bool,
}

/// What an app receives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AppEvent {
    /// The answer to `Hello`.
    Welcome { api: u32, permissions: Vec<Permission>, volumes: Volumes, #[serde(default)] format: Format },
    /// Someone opened the app or looks at a widget. The size is in the units of a node's `width`.
    Opened { view: String, width: f32, height: f32 },
    Closed { view: String },
    /// Someone used the part with this id. `value` is its new state, if it has one.
    /// For a callback in a Slint file, the id is like "State.toggled" and the value lists its arguments.
    Input { view: String, id: String, value: Value },
    States { states: Vec<Value> },
    /// What plays here has stopped, paused or gone on.
    Playback { state: PlayingState },
    /// Someone used the buttons of the player, for an app that shows a `Track`.
    PlaybackCommand { command: PlaybackCommand },
    Volumes(Volumes),
    /// Someone changed it in Settings. Show again whatever has a time in it.
    Format(Format),
    /// Home Assistant changed one of the app's entities. Confirm with `SetState`.
    EntityCommand { entity: String, value: Value },
    /// Someone said one of the sentences from `SetVoiceCommands`. `text` is what is left after replacing and stripping,
    /// `heard` is what was said, and `slots` has the values of the tags.
    VoiceCommand { intent: String, text: String, heard: String, slots: serde_json::Map<String, Value> },
    /// A browser sent something to one of the app's pages, and waits for `AnswerPage`.
    PageMessage { page: u64, call: u64, #[serde(default)] data: Value, #[serde(default)] file: Option<PageFile> },
    /// Nobody has used this page for a while.
    PageClosed { page: u64 },
    /// The request with this "ref" is done.
    Done { #[serde(rename = "ref")] reference: Value, result: Value },
    /// It did not work, or made no sense.
    Failed { #[serde(rename = "ref")] reference: Value, error: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayingState {
    Playing,
    Paused,
    Stopped,
}

// Between the service and the display

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppStatus {
    /// Waits until someone has read what it wants to do.
    #[default]
    NeedsReview,
    Running,
    Stopped,
    /// Ended by itself too often.
    Crashed,
    /// Has no program for this kind of computer.
    Unsupported,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// The whole path, or empty.
    pub icon: String,
    pub status: AppStatus,
    pub permissions: Vec<Permission>,
    pub widgets: Vec<WidgetEntry>,
    pub show_widgets: bool,
    /// With whole paths.
    pub views: BTreeMap<String, SlintView>,
    #[serde(default)]
    pub display: Display,
    /// It carries out the voice commands for alarms.
    #[serde(default)]
    pub alarms: bool,
}

/// What someone does to an app on the display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppCommand {
    /// Agrees to its permissions, and starts it.
    Allow,
    Start,
    Stop,
    /// With all its data.
    Uninstall,
    ShowWidgets(bool),
    Opened { view: String, width: f32, height: f32 },
    Closed { view: String },
    Input { view: String, id: String, value: Value },
    /// The answer to a dialog. `button` is empty when someone closed it.
    Answer { dialog: u64, button: String, text: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DialogRequest {
    pub id: u64,
    pub title: String,
    pub text: String,
    pub buttons: Vec<String>,
    pub field: Option<Field>,
    #[serde(default)]
    pub time: Option<DayTime>,
    #[serde(default)]
    pub file: Option<FileFilter>,
    #[serde(default)]
    pub alert: bool,
    #[serde(default)]
    pub qr: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{from_line, to_line};
    use serde_json::json;

    fn manifest() -> Value {
        json!({"id": "dev.example.lamp", "name": "Lamp", "version": "1.0", "api": 1, "daemons": [{"name": "main", "run": {"any": ["python3", "main.py"], "linux-aarch64": ["bin/lamp"]}}]})
    }

    #[test]
    fn manifests_name_a_program_for_each_platform() {
        let manifest: Manifest = serde_json::from_value(manifest()).unwrap();
        assert_eq!(manifest.check(), Ok(()));
        assert_eq!(manifest.daemons[0].command("linux-aarch64").unwrap(), ["bin/lamp"]);
        assert_eq!(manifest.daemons[0].command("macos-x86_64").unwrap(), ["python3", "main.py"]);
        assert_eq!(DaemonEntry { name: "x".into(), run: [("linux-arm".into(), vec!["x".into()])].into() }.command("linux-aarch64"), None);
    }

    #[test]
    fn every_video_has_a_name_of_its_own() {
        let check = |children: Value| serde_json::from_value::<Node>(json!({"children": children})).unwrap().check();
        assert_eq!(check(json!([{"type": "video", "id": "a", "controls": ["play", "full-screen"]}, {"type": "row", "children": [{"type": "video", "id": "b"}]}])), Ok(()));
        assert!(check(json!([{"type": "video"}])).is_err());
        assert!(check(json!([{"type": "video", "id": "a"}, {"type": "row", "children": [{"type": "video", "id": "a"}]}])).is_err());
        assert!(is_video_address("rtsp://camera/1") && !is_video_address("file:///etc/passwd") && !is_video_address("concat:a|b"));
    }

    #[test]
    fn manifests_say_how_the_app_is_shown() {
        let display = |value: Value| {
            let mut changed = manifest();
            changed["display"] = value;
            serde_json::from_value::<Manifest>(changed).unwrap().display
        };
        assert_eq!(serde_json::from_value::<Manifest>(manifest()).unwrap().display, Display { full_screen: false, title_bar: true });
        assert_eq!(display(json!({"full-screen": true})), Display { full_screen: true, title_bar: true });
        assert_eq!(display(json!({"title-bar": false})), Display { full_screen: false, title_bar: false });
    }

    #[test]
    fn bad_manifests_are_refused() {
        for (field, value) in [("id", json!("../../etc")), ("id", json!("a..b")), ("id", json!(".hidden")), ("id", json!("Upper")), ("name", json!(" ")), ("api", json!(2)), ("daemons", json!([])), ("widgets", json!([{"id": "main"}])), ("widgets", json!([{"id": "settings"}])), ("views", json!({"other": {"file": "a.slint", "component": "App"}})), ("views", json!({"main": {"file": "a.slint", "component": "A } from"}}))] {
            let mut changed = manifest();
            changed[field] = value.clone();
            assert!(serde_json::from_value::<Manifest>(changed).unwrap().check().is_err(), "{field}: {value}");
        }
    }

    #[test]
    fn requests_read_as_documented() {
        let show: AppRequest = from_line(r#"{"type":"show","ref":3,"root":{"type":"card","children":[{"type":"level-tile","id":"lamp","value":12.5}]}}"#).unwrap();
        let AppRequest::Show { view, root } = show else { panic!("another request") };
        assert_eq!((view.as_str(), root.kind, root.children[0].kind, root.children[0].value), ("main", Kind::Card, Kind::LevelTile, Some(12.5)));
        assert!(matches!(from_line(r#"{"type":"dialog","title":"Name?","field":{"label":"Name"}}"#), Ok(AppRequest::Dialog { field: Some(_), .. })));
        assert!(matches!(from_line(r#"{"type":"set-volumes","media":20}"#), Ok(AppRequest::SetVolumes { media: Some(20), assistant: None, .. })));
        assert!(matches!(from_line(r#"{"type":"transcribe"}"#), Ok(AppRequest::Transcribe)));
        let failed = AppEvent::Failed { reference: json!(3), error: "No".into() };
        assert_eq!(serde_json::from_str::<Value>(&to_line(&failed)).unwrap(), json!({"type": "failed", "ref": 3, "error": "No"}));
    }

    #[test]
    fn views_have_limits() {
        let wide = Node { children: vec![Node::default(); MAX_NODES], ..Default::default() };
        assert!(wide.check().is_err());
        let deep = (0..MAX_DEPTH + 1).fold(Node::default(), |inner, _| Node { children: vec![inner], ..Default::default() });
        assert!(deep.check().is_err());
        assert!(Node { children: vec![Node::default(); 20], ..Default::default() }.check().is_ok());
    }

    /// The examples have to be readable, and may only have fields that exist.
    #[test]
    fn the_documentation_is_right() {
        fn lost(written: &Value, read: &Value) -> Option<String> {
            match written {
                Value::Object(fields) => fields.iter().filter(|(_, value)| !matches!(value, Value::Null | Value::Bool(false)) && **value != json!("")).find_map(|(name, value)| match read.get(name) {
                    Some(read) => lost(value, read),
                    None => Some(name.clone()),
                }),
                Value::Array(items) => items.iter().enumerate().find_map(|(index, item)| lost(item, &read[index])),
                _ => None,
            }
        }
        fn read<T: Serialize + for<'a> Deserialize<'a>>(value: &Value) -> Result<Value, String> {
            serde_json::from_value::<T>(value.clone()).map(|read| json!(read)).map_err(|error| error.to_string())
        }
        let text = include_str!("../../docs/apps.md");
        let mut count = 0;
        for block in text.split("\n```json").skip(1) {
            let (kind, rest) = block.split_once('\n').unwrap();
            for value in serde_json::Deserializer::from_str(rest.split("\n```").next().unwrap()).into_iter::<Value>() {
                let mut value = value.unwrap();
                let again = if kind == " manifest" {
                    assert_eq!(serde_json::from_value::<Manifest>(value.clone()).unwrap().check(), Ok(()));
                    read::<Manifest>(&value)
                } else {
                    read::<AppEvent>(&value).or_else(|_| read::<AppRequest>(&value)).or_else(|_| read::<Node>(&value))
                };
                let again = again.unwrap_or_else(|error| panic!("{value}: {error}"));
                if again.get("ref").is_none() {
                    value.as_object_mut().unwrap().remove("ref");
                }
                assert_eq!(lost(&value, &again), None, "{value}");
                count += 1;
            }
        }
        assert!(count > 30, "only {count} examples");
    }
}
