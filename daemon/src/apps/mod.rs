//! Hosts the apps that people drop in. One thread owns everything about them; the others send it messages.
//! See `docs/apps.md` for the side of the apps.
mod home;
mod package;
mod process;

use crate::Service;
use crate::commands;
use crate::sentences::{self, Commands};
use crate::pages::{Content, Page, Plan, Sent};
use crate::voice::{self, AppEntity, AppSound};
use home::{Access, Watch};
use package::Folders;
use process::{Process, Surroundings};
use rosebush_protocol::apps::{API, AppCommand, AppEvent, AppInfo, AppRequest, AppStatus, Control, DialogRequest, Entity, EntityKind, Format, Kind, MAIN_VIEW, Manifest, Node, PageFile, PageRequest, Permission, PlayingState, SETTINGS_VIEW, Track, is_video_address, socket_path};
use rosebush_protocol::{PlaybackCommand, PlaybackState, Volumes, to_line, write_private};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Takes the place of an app's id for Rosebush's own voice commands. It comes before all of those.
const ROSEBUSH: &str = "";
/// Views go to the display this often at most.
const TICK: Duration = Duration::from_millis(50);
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Messages that may wait for an app before it counts as stuck.
const BACKLOG: usize = 512;
const MAX_LINE: u64 = 4 * 1024 * 1024;
const HELLO_LIMIT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ENTITIES: usize = 100;
const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SOUND_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAGES: usize = 4;
/// The biggest QR code has room for a little more, but nobody could scan it from this screen.
const MAX_CODE: usize = 600;
/// From a browser.
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// How long a browser waits for an app.
const ANSWER_LIMIT: Duration = Duration::from_secs(60);

/// Who a voice command is for. That one gets it with the message.
pub enum Found {
    Rosebush(sentences::Command),
    App(Message),
}

pub enum Message {
    Joined(usize, String, Link),
    /// Connection, "ref" and content.
    Asked(usize, Value, Result<AppRequest, String>),
    Left(usize),
    Command(String, AppCommand),
    States { states: Vec<Value>, all: bool },
    /// A browser sent this to the page with this number, and waits.
    PageSent(u64, Sent, SyncSender<Result<Value, String>>),
    PageOver(u64),
    /// The address or token for Home Assistant may have changed.
    HomeChanged,
    /// What the speaker does with the sound of this number: seconds into it and its length, or `None` when it is over.
    Sound(u64, Option<Sounding>),
    /// The sound of this number is ready to play, for this connection and "ref".
    Loaded(u64, usize, Value, Result<Box<Load>, String>),
    /// The picture of this name, for the app that plays.
    Cover(String, String, Vec<u8>),
    /// From a player's buttons, for the app that plays.
    Playback(PlaybackCommand),
    /// Other music has started.
    Outplayed,
    Entity(u32, Value),
    /// Someone said a sentence of this app's.
    Spoken(String, sentences::Command),
    Volumes(Volumes),
    Stop(Sender<()>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sounding {
    pub playing: bool,
    pub position: f64,
    pub length: f64,
}

pub struct Load {
    app: String,
    data: Vec<u8>,
    state: PlaybackState,
    cover: String,
    repeat: bool,
}

/// The way back to an app.
#[derive(Clone)]
pub struct Link {
    lines: SyncSender<String>,
    stream: Arc<UnixStream>,
}

impl Link {
    fn send(&self, event: &AppEvent) {
        if self.lines.try_send(to_line(event)).is_err() {
            // It does not read. The end of the connection tells it that something is missing.
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }

    fn answer(&self, reference: &Value, result: Result<Value, String>) {
        match result {
            // Nobody waits for good news without a "ref".
            Ok(_) if reference.is_null() => {}
            Ok(result) => self.send(&AppEvent::Done { reference: reference.clone(), result }),
            Err(error) => self.send(&AppEvent::Failed { reference: reference.clone(), error }),
        }
    }
}

/// What someone has decided about an app, and what has to survive a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Choices {
    /// The permissions that someone has agreed to. `None` until then.
    allowed: Option<Vec<Permission>>,
    stopped: bool,
    show_widgets: bool,
    /// Home Assistant forgets entities, with all that people have set for them, as soon as they are missing once.
    entities: Vec<Entity>,
}

impl Default for Choices {
    fn default() -> Self {
        Self { allowed: None, stopped: false, show_widgets: true, entities: Vec::new() }
    }
}

struct App {
    manifest: Manifest,
    choices: Choices,
    /// Known to its programs only. A new one with every start.
    token: String,
    processes: Vec<Process>,
    watches: Vec<String>,
    /// Those that the display has.
    views: BTreeSet<String>,
}

impl App {
    fn status(&self) -> AppStatus {
        if let Some(status) = package::status(&self.manifest) {
            status
        } else if !self.is_allowed() {
            AppStatus::NeedsReview
        } else if self.processes.iter().any(Process::has_crashed) {
            AppStatus::Crashed
        } else if self.processes.iter().any(Process::is_running) {
            AppStatus::Running
        } else {
            AppStatus::Stopped
        }
    }

    /// An update that wants more has to ask again.
    fn is_allowed(&self) -> bool {
        self.choices.allowed.as_ref().is_some_and(|allowed| self.manifest.permissions.iter().all(|permission| allowed.contains(permission)))
    }
}

/// What an app plays, or says that it plays.
struct Playing {
    app: String,
    /// The number of the sound if this display makes it.
    sound: Option<u64>,
    state: PlaybackState,
    /// The name that the app gave, and the picture once it is there.
    cover: String,
    image: Vec<u8>,
}

/// The other parts of the service keep this.
pub struct Apps {
    sender: Sender<Message>,
    /// For a voice satellite that starts later.
    entities: Arc<Mutex<Vec<AppEntity>>>,
    /// The voice satellite has to know at once whether a sentence is for an app.
    commands: Arc<Mutex<BTreeMap<String, Commands>>>,
}

impl Apps {
    /// Reads what is installed. `run` starts it.
    pub fn new(data: &Path, home: &Path) -> std::io::Result<(Self, Host)> {
        let folders = Folders::new(data)?;
        let (sender, receiver) = mpsc::channel();
        let entities = Arc::new(Mutex::new(Vec::new()));
        let commands = Arc::new(Mutex::new(BTreeMap::from([(ROSEBUSH.to_owned(), commands::sentences([]))])));
        let choices: BTreeMap<String, Choices> = match fs::read(folders.settings()) {
            Ok(contents) => serde_json::from_slice(&contents).unwrap_or_else(|error| {
                log::error!("Could not read what was decided about the apps: {error}");
                BTreeMap::new()
            }),
            Err(_) => BTreeMap::new(),
        };
        let mut host = Host {
            data: data.to_owned(),
            home: home.to_owned(),
            folders,
            sender: sender.clone(),
            receiver,
            entities: entities.clone(),
            commands: commands.clone(),
            choices,
            apps: BTreeMap::new(),
            links: HashMap::new(),
            tokens: Arc::default(),
            changed_views: BTreeMap::new(),
            open: BTreeMap::new(),
            states: BTreeMap::new(),
            watch: None,
            dialogs: BTreeMap::new(),
            last_dialog: 0,
            pages: BTreeMap::new(),
            last_page: 0,
            calls: BTreeMap::new(),
            last_call: 0,
            playing: None,
            last_sound: 0,
            volumes: Volumes::default(),
            format: read_format(data).unwrap_or_default(),
            shown: Vec::new(),
            dropped: HashMap::new(),
        };
        for manifest in host.folders.list() {
            host.add(manifest);
        }
        *entities.lock().unwrap() = host.all_entities();
        Ok((Self { sender, entities, commands }, host))
    }

    pub fn tell(&self, message: Message) {
        let _ = self.sender.send(message);
    }

    pub fn entities(&self) -> Vec<AppEntity> {
        self.entities.lock().unwrap().clone()
    }

    /// Whose voice command this is. `phrase` is the wake word before it, if there was one. With `apps_only`, Rosebush's own do not count.
    pub fn find_command(&self, text: &str, phrase: &str, apps_only: bool) -> Option<Found> {
        let (app, command) = sentences::find(self.commands.lock().unwrap().iter().filter(|(app, _)| !apps_only || *app != ROSEBUSH), text, phrase)?;
        if app == ROSEBUSH {
            log::info!("The voice command {} is for Rosebush", command.intent);
            return Some(Found::Rosebush(command));
        }
        log::info!("The voice command {} is for {app}", command.intent);
        Some(Found::App(Message::Spoken(app, command)))
    }

    /// Ends all programs of the apps.
    pub fn stop(&self) {
        let (done, wait) = mpsc::channel();
        self.tell(Message::Stop(done));
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }
}

pub struct Host {
    data: PathBuf,
    /// Has the socket.
    home: PathBuf,
    folders: Folders,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    entities: Arc<Mutex<Vec<AppEntity>>>,
    commands: Arc<Mutex<BTreeMap<String, Commands>>>,
    choices: BTreeMap<String, Choices>,
    apps: BTreeMap<String, App>,
    links: HashMap<usize, (String, Link)>,
    /// Which app has which token.
    tokens: Arc<Mutex<HashMap<String, String>>>,
    /// Views that the display does not have yet.
    changed_views: BTreeMap<(String, String), Node>,
    /// What someone looks at, with its size.
    open: BTreeMap<(String, String), (f32, f32)>,
    /// Of Home Assistant's entities.
    states: BTreeMap<String, Value>,
    watch: Option<Watch>,
    /// Who waits for the answer: app, connection and "ref".
    dialogs: BTreeMap<u64, (String, usize, Value)>,
    last_dialog: u64,
    /// For browsers, with the app and the connection that opened them.
    pages: BTreeMap<u64, (String, usize, Page)>,
    last_page: u64,
    /// Browsers that wait, with the page that they use.
    calls: BTreeMap<u64, (u64, SyncSender<Result<Value, String>>)>,
    last_call: u64,
    playing: Option<Playing>,
    last_sound: u64,
    volumes: Volumes,
    format: Format,
    shown: Vec<AppInfo>,
    /// Zip files in the drop folder with their size and time, to see when they are complete.
    dropped: HashMap<PathBuf, (u64, Option<SystemTime>)>,
}

impl Host {
    /// Starts the apps and serves them from now on.
    pub fn run(mut self, service: Arc<Service>) {
        match listen(&socket_path(&self.home)) {
            Ok(listener) => {
                let (tokens, sender) = (self.tokens.clone(), self.sender.clone());
                thread::spawn(move || accept(&listener, &tokens, &sender));
            }
            Err(error) => return log::error!("The apps cannot run: {error}"),
        }
        thread::spawn(move || {
            for app in self.apps.keys().cloned().collect::<Vec<_>>() {
                self.start(&app);
            }
            let (mut looked, mut flushed) = (Instant::now(), Instant::now());
            loop {
                let patience = if self.changed_views.is_empty() { LOOK_EVERY / 2 } else { TICK };
                match self.receiver.recv_timeout(patience) {
                    Ok(Message::Stop(done)) => {
                        let ended: Vec<_> = self.apps.values_mut().flat_map(|app| &mut app.processes).filter_map(Process::stop).collect();
                        ended.into_iter().for_each(|thread| drop(thread.join()));
                        self.pages.clear();
                        let _ = done.send(());
                        return;
                    }
                    Ok(message) => self.handle(&service, message),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if looked.elapsed() >= LOOK_EVERY {
                    looked = Instant::now();
                    self.look_for_zips(&service);
                    self.follow_format();
                }
                self.check_processes();
                // The list goes first, because it says which apps there are.
                self.show_apps(&service);
                if !self.changed_views.is_empty() && flushed.elapsed() >= TICK {
                    flushed = Instant::now();
                    for ((app, view), root) in std::mem::take(&mut self.changed_views) {
                        service.show_app_view(app, view, Some(root));
                    }
                }
            }
        });
    }

    /// The display keeps this in its own file, and saves it at every change.
    fn follow_format(&mut self) {
        let Some(format) = read_format(&self.data).filter(|format| *format != self.format) else { return };
        self.format = format;
        self.links.values().for_each(|(_, link)| link.send(&AppEvent::Format(format)));
    }

    // Installing

    fn add(&mut self, manifest: Manifest) {
        let choices = self.choices.get(&manifest.id).cloned().unwrap_or_default();
        self.apps.insert(manifest.id.clone(), App { manifest, choices, token: String::new(), processes: Vec::new(), watches: Vec::new(), views: BTreeSet::new() });
    }

    fn look_for_zips(&mut self, service: &Service) {
        let mut found = HashMap::new();
        for entry in fs::read_dir(self.folders.drop()).into_iter().flatten().flatten() {
            let path = entry.path();
            let is_zip = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
            if let Ok(about) = fs::metadata(&path)
                && is_zip
                && about.is_file()
                && about.len() > 0
            {
                found.insert(path, (about.len(), about.modified().ok()));
            }
        }
        let before = std::mem::replace(&mut self.dropped, found);
        // One that did not change since the last look has arrived completely.
        let ready: Vec<_> = self.dropped.iter().filter(|(path, about)| before.get(*path) == Some(about)).map(|(path, _)| path.clone()).collect();
        for zip in ready {
            self.dropped.remove(&zip);
            match self.install(service, &zip) {
                Ok((name, true)) => service.app_notification(format!("{name} is installed"), "Open it from the Apps page.".into(), String::new()),
                Ok((name, false)) => service.app_notification(format!("{name} is installed"), "See what it wants to do in Settings, Apps, and allow it.".into(), String::new()),
                Err(error) => {
                    let name = zip.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    log::error!("Could not install {name}: {error}");
                    service.app_notification(format!("Could not install {name}"), format!("The app was refused: {error}."), String::new());
                    // Otherwise it would fail again every second.
                    if fs::rename(&zip, zip.with_extension("zip.failed")).is_err() {
                        let _ = fs::remove_file(&zip);
                    }
                }
            }
        }
    }

    /// Returns the name, and whether it may start.
    fn install(&mut self, service: &Service, zip: &Path) -> Result<(String, bool), String> {
        let unpacked = self.folders.unpack(zip)?;
        let manifest = unpacked.manifest().clone();
        self.stop(service, &manifest.id, true);
        unpacked.install(&self.folders).map_err(|error| error.to_string())?;
        self.folders.archive(zip, &manifest);
        log::info!("Installed {} {}", manifest.name, manifest.version);
        let (id, name) = (manifest.id.clone(), manifest.name.clone());
        self.add(manifest);
        self.start(&id);
        Ok((name, self.apps[&id].is_allowed()))
    }

    fn uninstall(&mut self, service: &Service, app: &str) {
        self.stop(service, app, true);
        if let Err(error) = self.folders.uninstall(app) {
            log::error!("Could not remove {app}: {error}");
        }
        self.apps.remove(app);
        self.choices.remove(app);
        self.open.retain(|(owner, _), _| owner != app);
        self.save();
        self.show_entities(service);
    }

    fn choose(&mut self, app: &str, change: impl FnOnce(&mut Choices)) {
        let Some(app) = self.apps.get_mut(app) else { return };
        change(&mut app.choices);
        self.choices.insert(app.manifest.id.clone(), app.choices.clone());
        self.save();
    }

    fn save(&self) {
        let mut choices = self.choices.clone();
        // They would be out of date after a restart.
        choices.values_mut().flat_map(|choices| &mut choices.entities).for_each(|entity| entity.state = Value::Null);
        let saved = serde_json::to_vec_pretty(&choices).map_err(std::io::Error::other).and_then(|contents| write_private(&self.folders.settings(), &contents));
        if let Err(error) = saved {
            log::error!("Could not save what was decided about the apps: {error}");
        }
    }

    // Running

    fn start(&mut self, id: &str) {
        let Some(app) = self.apps.get_mut(id) else { return };
        if package::status(&app.manifest).is_some() || !app.is_allowed() || app.choices.stopped || app.processes.iter().any(Process::is_running) {
            return;
        }
        let mut tokens = self.tokens.lock().unwrap();
        tokens.remove(&app.token);
        app.token = uuid::Uuid::new_v4().simple().to_string();
        tokens.insert(app.token.clone(), id.to_owned());
        app.processes = app.manifest.daemons.iter().cloned().map(Process::new).collect();
    }

    /// `wait` returns only when its programs have ended.
    fn stop(&mut self, service: &Service, id: &str, wait: bool) {
        let Some(app) = self.apps.get_mut(id) else { return };
        self.tokens.lock().unwrap().remove(&app.token);
        let ended: Vec<_> = app.processes.iter_mut().filter_map(Process::stop).collect();
        app.processes.clear();
        if wait {
            ended.into_iter().for_each(|thread| drop(thread.join()));
        }
        self.links.retain(|_, (owner, link)| {
            let keep = owner != id;
            if !keep {
                let _ = link.stream.shutdown(Shutdown::Both);
            }
            keep
        });
        self.forget(service, id);
    }

    fn check_processes(&mut self) {
        let socket = socket_path(&self.home);
        for (id, app) in &mut self.apps {
            let (program, data) = (self.folders.program(id), self.folders.data(id));
            let surroundings = Surroundings { program: &program, data: &data, shared: self.folders.shared(), socket: &socket, token: &app.token };
            app.processes.iter_mut().for_each(|process| process.check(&app.manifest, &surroundings));
        }
    }

    /// Clears away what an app has left behind when its last connection ends.
    fn forget(&mut self, service: &Service, id: &str) {
        let Some(app) = self.apps.get_mut(id) else { return };
        app.watches.clear();
        self.commands.lock().unwrap().remove(id);
        for view in std::mem::take(&mut app.views) {
            service.show_app_view(id.to_owned(), view, None);
        }
        self.changed_views.retain(|(owner, _), _| owner != id);
        self.close_dialogs(service, |owner, _| owner == id);
        self.close_pages(|_, owner, _| owner == id);
        if self.playing.as_ref().is_some_and(|playing| playing.app == id) {
            self.end_playing(service);
        }
        let Some(app) = self.apps.get_mut(id) else { return };
        for entity in app.choices.entities.iter_mut().filter(|entity| !entity.state.is_null()) {
            entity.state = Value::Null;
            service.show_entity_state(entity_key(id, &entity.id), Value::Null);
        }
        *self.entities.lock().unwrap() = self.all_entities();
        self.watch_home();
    }

    fn show_apps(&mut self, service: &Service) {
        let path = |id: &str, name: &str| self.folders.resolve(id, name).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        let mut list: Vec<_> = self
            .apps
            .iter()
            .map(|(id, app)| AppInfo {
                id: id.clone(),
                name: app.manifest.name.clone(),
                version: app.manifest.version.clone(),
                description: app.manifest.description.clone(),
                icon: if app.manifest.icon.is_empty() { String::new() } else { path(id, &app.manifest.icon) },
                status: app.status(),
                permissions: app.manifest.permissions.clone(),
                widgets: app.manifest.widgets.clone(),
                show_widgets: app.choices.show_widgets,
                views: app.manifest.views.iter().map(|(name, view)| (name.clone(), rosebush_protocol::apps::SlintView { file: path(id, &view.file), component: view.component.clone() })).collect(),
                display: app.manifest.display,
                alarms: app.manifest.alarms,
            })
            .collect();
        list.sort_by_key(|app| app.name.to_lowercase());
        if list != self.shown {
            self.commands.lock().unwrap().insert(ROSEBUSH.to_owned(), commands::sentences(list.iter().map(|app| (app.id.as_str(), app.name.as_str()))));
            self.shown.clone_from(&list);
            service.show_apps(list);
        }
    }

    // Messages

    fn send(&self, app: &str, event: &AppEvent) {
        self.links.values().filter(|(owner, _)| owner == app).for_each(|(_, link)| link.send(event));
    }

    fn handle(&mut self, service: &Arc<Service>, message: Message) {
        match message {
            Message::Joined(id, app, link) => {
                let Some(known) = self.apps.get(&app) else { return };
                self.volumes = service.volumes();
                link.send(&AppEvent::Welcome { api: API, permissions: known.manifest.permissions.clone(), volumes: self.volumes, format: self.format });
                for ((_, view), (width, height)) in self.open.iter().filter(|((owner, _), _)| *owner == app) {
                    link.send(&AppEvent::Opened { view: view.clone(), width: *width, height: *height });
                }
                self.links.insert(id, (app, link));
            }
            Message::Left(id) => {
                if let Some((app, _)) = self.links.remove(&id) {
                    self.close_dialogs(service, |_, connection| connection == id);
                    self.close_pages(|_, _, connection| connection == id);
                    if !self.links.values().any(|(owner, _)| *owner == app) {
                        self.forget(service, &app);
                    }
                }
            }
            Message::Asked(id, reference, request) => {
                let Some((app, link)) = self.links.get(&id).cloned() else { return };
                match request.and_then(|request| self.permit(&app, &request).and_then(|()| self.serve(service, id, &app, &link, &reference, request))) {
                    // The answer comes later.
                    Ok(None) => {}
                    Ok(Some(result)) => link.answer(&reference, Ok(result)),
                    Err(error) => link.answer(&reference, Err(error)),
                }
            }
            Message::Command(app, command) => self.command(service, &app, command),
            Message::States { states, all } => {
                if all {
                    self.states.clear();
                }
                for (id, app) in self.apps.iter().filter(|(_, app)| !app.watches.is_empty()) {
                    let wanted: Vec<_> = states.iter().filter(|state| state["entity_id"].as_str().is_some_and(|entity| matches(&app.watches, entity))).cloned().collect();
                    if !wanted.is_empty() {
                        self.send(id, &AppEvent::States { states: wanted });
                    }
                }
                for state in states {
                    let Some(entity) = state["entity_id"].as_str().map(str::to_owned) else { continue };
                    if state["state"].is_null() { self.states.remove(&entity) } else { self.states.insert(entity, state) };
                }
            }
            Message::PageSent(page, sent, answer) => {
                let Some((_, connection, _)) = self.pages.get(&page) else { return };
                let Some((_, link)) = self.links.get(connection) else { return };
                self.last_call += 1;
                let (data, file) = match sent {
                    Sent::Data(data) => (data, None),
                    Sent::File { name, path, size } => (Value::Null, Some(PageFile { name, path: path.to_string_lossy().into_owned(), size })),
                };
                link.send(&AppEvent::PageMessage { page, call: self.last_call, data, file });
                self.calls.insert(self.last_call, (page, answer));
            }
            Message::PageOver(page) => {
                if let Some((_, connection, _)) = self.pages.get(&page)
                    && let Some((_, link)) = self.links.get(connection)
                {
                    link.send(&AppEvent::PageClosed { page });
                }
                self.close_pages(|number, _, _| number == page);
            }
            Message::HomeChanged => self.watch_home(),
            Message::Loaded(number, id, reference, loaded) => {
                let Some((_, link)) = self.links.get(&id).cloned() else { return };
                link.answer(&reference, loaded.and_then(|load| self.play(service, number, *load)));
            }
            Message::Cover(app, name, image) => {
                if let Some(playing) = self.playing.as_mut().filter(|playing| playing.app == app && playing.cover == name) {
                    playing.image = image;
                    self.show_playing(service);
                }
            }
            Message::Sound(number, sounding) => self.follow_sound(service, number, sounding),
            Message::Playback(command) => {
                let Some(playing) = &self.playing else { return };
                match playing.sound {
                    Some(_) if command == PlaybackCommand::Stop => self.end_playing(service),
                    Some(_) => service.control_speaker(command),
                    None => self.send(&playing.app, &AppEvent::PlaybackCommand { command }),
                }
            }
            Message::Outplayed => self.yield_music(service),
            Message::Entity(key, value) => {
                let found = self.entities.lock().unwrap().iter().find(|entity| entity.key == key).map(|entity| (entity.app.clone(), entity.entity.id.clone()));
                if let Some((app, entity)) = found {
                    self.send(&app, &AppEvent::EntityCommand { entity, value });
                }
            }
            Message::Spoken(app, command) => self.send(&app, &AppEvent::VoiceCommand { intent: command.intent, text: command.text, heard: command.heard, slots: command.slots }),
            Message::Volumes(volumes) => {
                if self.volumes != volumes {
                    self.volumes = volumes;
                    self.links.values().for_each(|(_, link)| link.send(&AppEvent::Volumes(volumes)));
                }
            }
            Message::Stop(_) => {}
        }
    }

    /// From the display.
    fn command(&mut self, service: &Service, id: &str, command: AppCommand) {
        let Some(app) = self.apps.get(id) else { return };
        match command {
            AppCommand::Allow => {
                let permissions = app.manifest.permissions.clone();
                self.choose(id, |choices| (choices.allowed, choices.stopped) = (Some(permissions), false));
                self.start(id);
            }
            AppCommand::Start => self.start_again(id),
            AppCommand::Stop => {
                self.choose(id, |choices| choices.stopped = true);
                self.stop(service, id, false);
            }
            AppCommand::Uninstall => self.uninstall(service, id),
            AppCommand::ShowWidgets(show) => self.choose(id, |choices| choices.show_widgets = show),
            AppCommand::Opened { view, width, height } => {
                self.open.insert((id.to_owned(), view.clone()), (width, height));
                self.send(id, &AppEvent::Opened { view: view.clone(), width, height });
                if view == MAIN_VIEW {
                    self.start_again(id);
                }
            }
            AppCommand::Closed { view } => {
                if self.open.remove(&(id.to_owned(), view.clone())).is_some() {
                    self.send(id, &AppEvent::Closed { view });
                }
            }
            AppCommand::Input { view, id: part, value } => self.send(id, &AppEvent::Input { view, id: part, value }),
            AppCommand::Answer { dialog, button, text } => {
                if let Some((_, connection, reference)) = self.dialogs.remove(&dialog)
                    && let Some((_, link)) = self.links.get(&connection)
                {
                    link.answer(&reference, Ok(json!({"button": button, "text": text})));
                }
                // Other displays show it too.
                service.close_dialog(id.to_owned(), dialog);
            }
        }
    }

    fn start_again(&mut self, id: &str) {
        let Some(app) = self.apps.get(id) else { return };
        if app.choices.stopped {
            self.choose(id, |choices| choices.stopped = false);
        }
        self.start(id);
    }

    fn permit(&self, app: &str, request: &AppRequest) -> Result<(), String> {
        let needed = match request {
            AppRequest::WatchStates { .. } | AppRequest::CallService { .. } => Permission::Home,
            AppRequest::SetEntities { .. } | AppRequest::SetState { .. } => Permission::Entities,
            AppRequest::Play { .. } | AppRequest::ControlPlayback { .. } | AppRequest::NowPlaying { .. } | AppRequest::Speak { .. } => Permission::Audio,
            AppRequest::SetVolumes { .. } => Permission::Volume,
            AppRequest::Transcribe => Permission::Microphone,
            AppRequest::SetVoiceCommands { .. } => Permission::VoiceCommands,
            AppRequest::Notify { .. } | AppRequest::ClearNotification { .. } => Permission::Notifications,
            AppRequest::OpenPage(_) => Permission::Network,
            // Only those who opened one have its number.
            AppRequest::ClosePage { .. } | AppRequest::AnswerPage { .. } | AppRequest::CloseDialog => return Ok(()),
            AppRequest::Hello { .. } | AppRequest::Show { .. } | AppRequest::SetProperties { .. } | AppRequest::GetVolumes | AppRequest::Dialog { .. } => return Ok(()),
        };
        if self.apps.get(app).is_some_and(|app| app.manifest.permissions.contains(&needed)) {
            return Ok(());
        }
        Err(format!("The manifest does not ask for the permission {}", json!(needed)))
    }

    /// Returns the result, or `None` if the answer comes later.
    fn serve(&mut self, service: &Arc<Service>, connection: usize, app: &str, link: &Link, reference: &Value, request: AppRequest) -> Result<Option<Value>, String> {
        const DONE: Result<Option<Value>, String> = Ok(Some(Value::Null));
        let access = self.access();
        let known = self.apps.get_mut(app).ok_or("This app is gone")?;
        match request {
            AppRequest::Hello { .. } => return Err("Already connected".into()),
            AppRequest::Show { view, mut root } => {
                if view != MAIN_VIEW && view != SETTINGS_VIEW && !known.manifest.widgets.iter().any(|widget| widget.id == view) {
                    return Err(format!("The manifest has no widget \"{view}\""));
                }
                root.check()?;
                let mut missing = None;
                let may_sound = known.manifest.permissions.contains(&Permission::Audio);
                root.visit(&mut |node| {
                    if node.kind == Kind::Video && !may_sound {
                        node.muted = true;
                        node.controls.retain(|control| *control != Control::Sound);
                    }
                    if !node.src.is_empty() && !(node.kind == Kind::Video && is_video_address(&node.src)) {
                        match self.folders.resolve(app, &node.src) {
                            Some(path) => node.src = path.to_string_lossy().into_owned(),
                            None => missing = Some(std::mem::take(&mut node.src)),
                        }
                    }
                });
                known.views.insert(view.clone());
                self.changed_views.insert((app.to_owned(), view), root);
                if let Some(missing) = missing {
                    return Err(format!("There is no picture or video \"{missing}\" in the app's folders"));
                }
            }
            AppRequest::SetProperties { global, values } => service.show_app_properties(app.to_owned(), global, values),
            AppRequest::WatchStates { entities } => {
                known.watches = entities;
                access?;
                let states: Vec<_> = self.states.iter().filter(|(entity, _)| matches(&known.watches, entity)).map(|(_, state)| state.clone()).collect();
                if !states.is_empty() {
                    link.send(&AppEvent::States { states });
                }
                self.watch_home();
            }
            AppRequest::CallService { domain, service, data } => {
                let (access, link, reference) = (access?, link.clone(), reference.clone());
                log::info!("{}: {domain}.{service}", known.manifest.name);
                thread::spawn(move || link.answer(&reference, access.call_service(&domain, &service, &data)));
                return Ok(None);
            }
            AppRequest::Play { source, repeat, title, artist, album, cover } => {
                self.last_sound += 1;
                let (number, sender, reference, app) = (self.last_sound, self.sender.clone(), reference.clone(), app.to_owned());
                let file = self.folders.resolve(&app, &source);
                let state = PlaybackState { server: known.manifest.name.clone(), title, artist, album, speed: 1., commands: names(&[PlaybackCommand::Play, PlaybackCommand::Pause, PlaybackCommand::Stop]), ..Default::default() };
                thread::spawn(move || {
                    let loaded = load(&source, file, MAX_SOUND_BYTES).and_then(|data| voice::check_sound(data.clone()).map(|()| Box::new(Load { app, data, state, cover, repeat })));
                    let _ = sender.send(Message::Loaded(number, connection, reference, loaded));
                });
                return Ok(None);
            }
            AppRequest::ControlPlayback { command } => match &self.playing {
                Some(playing) if playing.app == app && playing.sound.is_some() => match command {
                    PlaybackCommand::Stop => self.end_playing(service),
                    PlaybackCommand::Play | PlaybackCommand::Pause => service.control_speaker(command),
                    _ => return Err("A sound can only play, pause and stop".into()),
                },
                _ => return Err("This app plays nothing".into()),
            },
            AppRequest::NowPlaying { track: None } => {
                if self.playing.as_ref().is_some_and(|playing| playing.app == app) {
                    self.end_playing(service);
                }
            }
            AppRequest::NowPlaying { track: Some(track) } => {
                let name = known.manifest.name.clone();
                self.show_track(service, app, name, track);
            }
            AppRequest::GetVolumes => return Ok(Some(json!(service.volumes()))),
            AppRequest::SetVolumes { media, assistant, notification } => {
                let old = service.volumes();
                let limit = |new: Option<u8>, old: u8| new.map_or(old, |new| new.min(100));
                service.choose_volumes(Volumes { media: limit(media, old.media), assistant: limit(assistant, old.assistant), notification: limit(notification, old.notification) });
                return Ok(Some(json!(service.volumes())));
            }
            AppRequest::Speak { text } => {
                let (access, link, reference, service) = (access?, link.clone(), reference.clone(), service.clone());
                service.can_talk()?;
                thread::spawn(move || link.answer(&reference, access.speech(&text).and_then(|address| service.say(address, text)).map(|()| Value::Null)));
                return Ok(None);
            }
            AppRequest::Transcribe => {
                let (access, link, reference, service) = (access?, link.clone(), reference.clone(), service.clone());
                service.can_listen()?;
                log::info!("{} listens", known.manifest.name);
                thread::spawn(move || link.answer(&reference, access.transcribe(|| service.dictate()).map(|text| json!({"text": text}))));
                return Ok(None);
            }
            AppRequest::SetVoiceCommands { sentences, slots, strip } => {
                let commands = Commands::new(&sentences, &slots, &strip)?;
                self.commands.lock().unwrap().insert(app.to_owned(), commands);
            }
            AppRequest::Notify { title, message, tag } => {
                if message.trim().is_empty() {
                    return Err("A notification needs a message".into());
                }
                let title = if title.is_empty() { known.manifest.name.clone() } else { title };
                service.app_notification(title, message, if tag.is_empty() { tag } else { format!("{app}/{tag}") });
            }
            AppRequest::ClearNotification { tag } => service.app_notification(String::new(), String::new(), format!("{app}/{tag}")),
            AppRequest::Dialog { title, text, buttons, field, time, file, alert, qr } => {
                if time.is_some_and(|time| time.hour > 23 || time.minute > 59) {
                    return Err("That is not a time of the day".into());
                }
                // One at a time from each app, or it could lock the screen.
                self.close_dialogs(service, |owner, _| owner == app);
                self.last_dialog += 1;
                self.dialogs.insert(self.last_dialog, (app.to_owned(), connection, reference.clone()));
                if qr.len() > MAX_CODE {
                    return Err(format!("A QR code holds {MAX_CODE} bytes at most"));
                }
                if alert {
                    // Nobody should sleep through an alarm because of a "shut up" the evening before.
                    service.end_silence();
                }
                let buttons = if buttons.is_empty() { vec!["OK".into()] } else { buttons.into_iter().take(3).collect() };
                service.show_dialog(app.to_owned(), DialogRequest { id: self.last_dialog, title, text, buttons, field, time, file, alert, qr });
                return Ok(None);
            }
            AppRequest::CloseDialog => self.close_dialogs(service, |owner, _| owner == app),
            AppRequest::OpenPage(request) => return self.open_page(service, connection, app, request).map(Some),
            AppRequest::ClosePage { page } => self.close_pages(|number, owner, _| number == page && owner == app),
            AppRequest::AnswerPage { call, result, error } => {
                let page = self.calls.get(&call).map(|(page, _)| *page);
                if page.and_then(|page| self.pages.get(&page)).is_none_or(|(owner, ..)| owner != app) {
                    return Err("Nobody waits for this answer any more".into());
                }
                if let Some((_, answer)) = self.calls.remove(&call) {
                    let _ = answer.try_send(if error.is_empty() { Ok(result) } else { Err(error) });
                }
            }
            AppRequest::SetEntities { mut entities } => {
                check_entities(&entities)?;
                let defaults = |entity: &mut Entity| {
                    if entity.name.trim().is_empty() {
                        entity.name.clone_from(&entity.id);
                    }
                    if entity.kind == EntityKind::Number {
                        (entity.min, entity.max) = if entity.max > entity.min { (entity.min, entity.max) } else { (0., 100.) };
                        entity.step = if entity.step > 0. { entity.step } else { 1. };
                    }
                };
                entities.iter_mut().for_each(defaults);
                self.choose(app, |choices| choices.entities = entities);
                self.show_entities(service);
            }
            AppRequest::SetState { entity, state } => {
                let found = known.choices.entities.iter_mut().find(|known| known.id == entity).ok_or_else(|| format!("There is no entity \"{entity}\""))?;
                check_state(found, &state)?;
                if found.state == state {
                    return DONE;
                }
                found.state = state.clone();
                let key = entity_key(app, &entity);
                if let Some(shared) = self.entities.lock().unwrap().iter_mut().find(|shared| shared.key == key) {
                    shared.entity.state = state.clone();
                }
                service.show_entity_state(key, state);
            }
        }
        DONE
    }

    // Home Assistant

    fn access(&self) -> Result<Access, String> {
        Access::load(&self.data).ok_or_else(|| "Home Assistant is not set up".into())
    }

    /// Follows the states only while an app wants them.
    fn watch_home(&mut self) {
        let wanted = Access::load(&self.data).filter(|_| self.apps.values().any(|app| !app.watches.is_empty()));
        match wanted {
            Some(access) if self.watch.as_ref().is_none_or(|watch| watch.access != access) => self.watch = Some(Watch::start(access, self.sender.clone())),
            Some(_) => {}
            None => {
                self.watch = None;
                self.states.clear();
            }
        }
    }

    fn all_entities(&self) -> Vec<AppEntity> {
        let of = |(id, app): (&String, &App)| -> Vec<AppEntity> {
            app.choices
                .entities
                .iter()
                .map(|entity| AppEntity { key: entity_key(id, &entity.id), app: id.clone(), name: format!("{} {}", app.manifest.name, entity.name), entity: entity.clone() })
                .collect()
        };
        self.apps.iter().flat_map(of).collect()
    }

    fn show_entities(&self, service: &Service) {
        let entities = self.all_entities();
        self.entities.lock().unwrap().clone_from(&entities);
        service.show_entities(entities);
    }

    fn close_dialogs(&mut self, service: &Service, which: impl Fn(&str, usize) -> bool) {
        let closed: Vec<_> = self.dialogs.iter().filter(|(_, (app, connection, _))| which(app, *connection)).map(|(id, _)| *id).collect();
        for id in closed {
            if let Some((app, connection, reference)) = self.dialogs.remove(&id) {
                if let Some((_, link)) = self.links.get(&connection) {
                    link.answer(&reference, Ok(json!({"button": "", "text": ""})));
                }
                service.close_dialog(app, id);
            }
        }
    }

    // Pages for browsers

    fn open_page(&mut self, service: &Service, connection: usize, app: &str, request: PageRequest) -> Result<Value, String> {
        if self.pages.values().filter(|(owner, ..)| owner == app).count() >= MAX_PAGES {
            return Err(format!("An app can have {MAX_PAGES} pages at most. Close one"));
        }
        let content = if request.source.is_empty() {
            Content::File { title: request.title, text: request.text, extensions: request.extensions }
        } else {
            let page = self.folders.resolve(app, &request.source).ok_or_else(|| format!("There is no file \"{}\" in the app's folders", request.source))?;
            // Beside a page at the top are the app's programs or its private files.
            let tops = [self.folders.program(app), self.folders.data(app), self.folders.shared().to_owned()].map(|top| top.canonicalize().ok());
            let folder = page.parent().map(Path::to_owned).filter(|folder| !tops.contains(&Some(folder.clone())));
            Content::Site { page, folder }
        };
        self.last_page += 1;
        let number = self.last_page;
        let (sender, ender) = (Mutex::new(self.sender.clone()), Mutex::new(self.sender.clone()));
        let page = service.open_page(Plan {
            content,
            max_bytes: MAX_FILE_BYTES,
            incoming: self.folders.data(app).join(".incoming"),
            patience: Duration::from_secs(u64::from(request.minutes.clamp(1, 24 * 60)) * 60),
            take: Box::new(move |sent| {
                let (answer, wait) = mpsc::sync_channel(1);
                let _ = sender.lock().unwrap().send(Message::PageSent(number, sent, answer));
                wait.recv_timeout(ANSWER_LIMIT).unwrap_or_else(|error| {
                    Err(if error == RecvTimeoutError::Timeout { "The app did not answer in time." } else { "The app has closed this page." }.into())
                })
            }),
            ended: Box::new(move || drop(ender.lock().unwrap().send(Message::PageOver(number)))),
        })?;
        let address = page.address.clone();
        self.pages.insert(number, (app.to_owned(), connection, page));
        Ok(json!({"page": number, "address": address}))
    }

    /// By number, app and connection.
    fn close_pages(&mut self, which: impl Fn(u64, &str, usize) -> bool) {
        self.pages.retain(|number, (app, connection, _)| !which(*number, app, *connection));
        let pages = &self.pages;
        self.calls.retain(|_, (page, _)| pages.contains_key(page));
    }

    // Music

    fn play(&mut self, service: &Service, number: u64, load: Load) -> Result<Value, String> {
        if number != self.last_sound {
            return Err("Another sound took its place".into());
        }
        self.yield_music(service);
        service.pause_sendspin();
        service.end_films();
        if !service.play_app_sound(AppSound { number, title: load.state.title.clone(), data: load.data, repeat: load.repeat }) {
            return Err("Turn on the voice satellite in Settings, Voice. It owns the speaker".into());
        }
        self.load_cover(&load.app, &load.cover);
        self.playing = Some(Playing { app: load.app, sound: Some(number), state: PlaybackState { playing: true, measured: now(), ..load.state }, cover: load.cover, image: Vec::new() });
        self.show_playing(service);
        Ok(Value::Null)
    }

    fn show_track(&mut self, service: &Service, app: &str, name: String, track: Track) {
        let state = PlaybackState {
            server: name,
            playing: track.playing,
            title: track.title,
            artist: track.artist,
            album: track.album,
            position: track.position.max(0.),
            measured: now(),
            speed: 1.,
            length: track.length.max(0.),
            commands: names(&[PlaybackCommand::Play, PlaybackCommand::Pause, PlaybackCommand::Stop, PlaybackCommand::Next, PlaybackCommand::Previous, PlaybackCommand::Seek(0.)]),
            ..Default::default()
        };
        let own = self.playing.as_ref().is_some_and(|playing| playing.app == app && playing.sound.is_none());
        if !own {
            self.yield_music(service);
        }
        if state.playing && !self.playing.as_ref().is_some_and(|playing| playing.state.playing) {
            service.pause_sendspin();
            service.end_films();
        }
        let image = self.playing.take().filter(|playing| own && playing.cover == track.cover).map(|playing| playing.image);
        if image.is_none() {
            self.load_cover(app, &track.cover);
        }
        self.playing = Some(Playing { app: app.to_owned(), sound: None, state, cover: track.cover, image: image.unwrap_or_default() });
        self.show_playing(service);
    }

    fn load_cover(&self, app: &str, name: &str) {
        if name.is_empty() {
            return;
        }
        let (sender, app, name, file) = (self.sender.clone(), app.to_owned(), name.to_owned(), self.folders.resolve(app, name));
        thread::spawn(move || match load(&name, file, MAX_COVER_BYTES) {
            Ok(image) => drop(sender.send(Message::Cover(app, name, image))),
            Err(error) => log::warn!("No cover for {app}: {error}"),
        });
    }

    fn follow_sound(&mut self, service: &Service, number: u64, sounding: Option<Sounding>) {
        let Some(playing) = self.playing.as_mut().filter(|playing| playing.sound == Some(number)) else { return };
        let Some(sounding) = sounding else { return self.end_playing(service) };
        (playing.state.playing, playing.state.position, playing.state.length, playing.state.measured) = (sounding.playing, sounding.position, sounding.length, now());
        let state = if sounding.playing { PlayingState::Playing } else { PlayingState::Paused };
        self.send(&playing_app(&self.playing), &AppEvent::Playback { state });
        self.show_playing(service);
    }

    /// Makes room for other music.
    fn yield_music(&mut self, service: &Service) {
        let Some(playing) = &self.playing else { return };
        match playing.sound {
            // `end_playing` stops it.
            Some(_) => {}
            None if playing.state.playing => self.send(&playing.app, &AppEvent::PlaybackCommand { command: PlaybackCommand::Pause }),
            None => {}
        }
        self.end_playing(service);
    }

    fn end_playing(&mut self, service: &Service) {
        if let Some(playing) = self.playing.take() {
            if let Some(number) = playing.sound {
                service.stop_app_sound(number);
                self.send(&playing.app, &AppEvent::Playback { state: PlayingState::Stopped });
            }
            self.show_playing(service);
        }
    }

    fn show_playing(&self, service: &Service) {
        service.show_app_music(self.playing.as_ref().map(|playing| (playing.state.clone(), playing.image.clone())));
    }
}

fn playing_app(playing: &Option<Playing>) -> String {
    playing.as_ref().map(|playing| playing.app.clone()).unwrap_or_default()
}

fn names(commands: &[PlaybackCommand]) -> Vec<String> {
    commands.iter().map(|command| command.name().to_owned()).collect()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Whether one of the names is this entity. A name can end in "*".
fn matches(names: &[String], entity: &str) -> bool {
    names.iter().any(|name| name.strip_suffix('*').map_or(name == entity, |start| entity.starts_with(start)))
}

/// Stays the same for as long as Home Assistant should see the same entity. The numbers below 256 belong to the satellite itself.
fn entity_key(app: &str, entity: &str) -> u32 {
    app.bytes().chain([0]).chain(entity.bytes()).fold(0x811c_9dc5u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)) | 0x100
}

fn check_entities(entities: &[Entity]) -> Result<(), String> {
    if entities.len() > MAX_ENTITIES {
        return Err(format!("An app can have {MAX_ENTITIES} entities at most"));
    }
    let mut ids = BTreeSet::new();
    for entity in entities {
        if entity.id.is_empty() || !entity.id.chars().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_') {
            return Err(format!("The entity id \"{}\" can only have small letters, digits and underscores", entity.id));
        }
        if !ids.insert(&entity.id) {
            return Err(format!("There are two entities \"{}\"", entity.id));
        }
        if entity.kind == EntityKind::Select && entity.options.is_empty() {
            return Err(format!("\"{}\" needs options to select from", entity.id));
        }
        check_state(entity, &entity.state)?;
    }
    Ok(())
}

fn check_state(entity: &Entity, state: &Value) -> Result<(), String> {
    let fits = state.is_null()
        || match entity.kind {
            EntityKind::Sensor | EntityKind::Number => state.is_number(),
            EntityKind::BinarySensor | EntityKind::Switch => state.is_boolean(),
            EntityKind::TextSensor => state.is_string(),
            EntityKind::Select => state.as_str().is_some_and(|state| entity.options.iter().any(|option| option == state)),
            EntityKind::Button => false,
        };
    if fits { Ok(()) } else { Err(format!("{state} is not a state for \"{}\"", entity.id)) }
}

/// Reads one of the app's files, or an address.
fn load(name: &str, file: Option<PathBuf>, limit: u64) -> Result<Vec<u8>, String> {
    let data = match file {
        Some(file) if fs::metadata(&file).is_ok_and(|about| about.len() > limit) => return Err(format!("{name} is too big")),
        Some(file) => fs::read(file).map_err(|error| format!("{name}: {error}"))?,
        None if name.starts_with("http://") || name.starts_with("https://") => voice::fetch(name)?,
        None => return Err(format!("There is no file \"{name}\" in the app's folders or the shared one")),
    };
    if data.len() as u64 > limit { Err(format!("{name} is too big")) } else { Ok(data) }
}

/// The address of a sound in which the assistant says this.
pub fn speech(data: &Path, text: &str) -> Result<String, String> {
    Access::load(data).ok_or("Home Assistant is not set up")?.speech(text)
}

/// `None` if the display has no settings yet.
pub fn read_format(data: &Path) -> Option<Format> {
    let settings: Value = serde_json::from_slice(&fs::read(data.join("settings.json")).ok()?).ok()?;
    let is = |name: &str| settings[name].as_bool().unwrap_or_default();
    Some(Format { use_24_hour: is("use_24_hour_mode"), week_starts_on_monday: is("week_starts_on_monday") })
}

// Connections

fn listen(path: &Path) -> std::io::Result<UnixListener> {
    // The service has just made sure that it runs only once, and that nobody else gets into this folder.
    let _ = fs::remove_file(path);
    UnixListener::bind(path)
}

fn accept(listener: &UnixListener, tokens: &Arc<Mutex<HashMap<String, String>>>, host: &Sender<Message>) {
    let mut id = 0;
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            thread::sleep(LOOK_EVERY);
            continue;
        };
        id += 1;
        let (tokens, host) = (tokens.clone(), host.clone());
        thread::spawn(move || {
            if let Err(error) = converse(id, stream, &tokens, &host) {
                log::debug!("Lost an app: {error}");
            }
            let _ = host.send(Message::Left(id));
        });
    }
}

fn converse(id: usize, stream: UnixStream, tokens: &Mutex<HashMap<String, String>>, host: &Sender<Message>) -> std::io::Result<()> {
    let refuse = |why: &str| std::io::Error::other(why.to_owned());
    // On macOS a connection can take this over from the listener.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HELLO_LIMIT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let hello = read_line(&mut reader)?.ok_or_else(|| refuse("it said nothing"))?;
    let Ok(AppRequest::Hello { token }) = serde_json::from_value(hello) else { return Err(refuse("it did not say hello")) };
    let app = tokens.lock().unwrap().get(&token).cloned().ok_or_else(|| refuse("its token is not valid"))?;
    stream.set_read_timeout(None)?;
    let (lines, waiting) = mpsc::sync_channel::<String>(BACKLOG);
    let mut writer = stream.try_clone()?;
    let link = Link { lines, stream: Arc::new(stream) };
    thread::spawn(move || {
        for line in waiting {
            if writer.write_all(line.as_bytes()).is_err() {
                let _ = writer.shutdown(Shutdown::Both);
                break;
            }
        }
    });
    let _ = host.send(Message::Joined(id, app, link));
    while let Some(line) = read_line(&mut reader)? {
        let reference = line.get("ref").cloned().unwrap_or_default();
        let request = serde_json::from_value(line).map_err(|error| format!("Could not understand this: {error}"));
        let _ = host.send(Message::Asked(id, reference, request));
    }
    Ok(())
}

/// `None` at the end. What is no JSON at all becomes null.
fn read_line(reader: &mut impl BufRead) -> std::io::Result<Option<Value>> {
    let mut line = Vec::new();
    if reader.take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(std::io::Error::other("a line was too long or broken off"));
    }
    Ok(Some(serde_json::from_slice(&line).unwrap_or_default()))
}

#[cfg(test)]
mod tests;
