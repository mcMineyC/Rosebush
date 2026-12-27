//! Holds the parts together and serves the displays that connect to the socket.
use crate::apps::{self, Apps, Found, Message};
use crate::commands::{self, Order};
use crate::sentences;
use crate::film;
use crate::settings::Settings;
use crate::sendspin::{self, Sendspin};
use crate::pages::{Content, Page, Pages, Plan, Sent};
use crate::voice::{self, AppEntity, AppSound, Dictated, Satellite, Speaker};
use crate::{logging, relocate};
use crate::remote::{self, Music, OwnMusic};
use rosebush_protocol::apps::{AppInfo, AppStatus, DialogRequest, Node};
use rosebush_protocol::{Event, PlaybackCommand, PlaybackState, PlayerChoices, Request, ServiceSettings, VERSION, VoicePhase, VoiceState, Volumes, WakeWord, SOUND_EXTENSIONS, film_socket_path, from_line, socket_path, to_line, write_private};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, DirBuilder};
use std::io::{BufRead, BufReader, Error, ErrorKind, Result, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Messages that may wait for a display before it counts as stuck and has to connect again.
const BACKLOG: usize = 512;
const KEPT_LINES: usize = 100;
/// The uploaded notification sound, in the data folder.
const SOUND_FILE: &str = "notification-sound";
const MAX_SOUND_BYTES: u64 = 10 * 1024 * 1024;
/// The page for a sound closes when nobody has used it for this long.
const UPLOAD_PATIENCE: Duration = Duration::from_secs(10 * 60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Connected displays, and what a new one needs to know. Nothing may log while this is locked.
#[derive(Default)]
struct Displays {
    last_id: usize,
    connected: Vec<(usize, SyncSender<String>)>,
    voice: VoiceState,
    /// What the screen shows: `app_music` or `sendspin`.
    playback: PlaybackState,
    cover: Vec<u8>,
    sendspin: PlaybackState,
    sendspin_cover: Vec<u8>,
    app_music: Option<(PlaybackState, Vec<u8>)>,
    apps: Vec<AppInfo>,
    /// By app and view.
    views: BTreeMap<(String, String), Node>,
    /// By app and global.
    properties: BTreeMap<(String, String), serde_json::Map<String, Value>>,
    dialogs: Vec<(String, DialogRequest)>,
    log: VecDeque<Event>,
}

impl Displays {
    fn send(&mut self, event: &Event) {
        let line = to_line(event);
        self.connected.retain(|(_, display)| display.try_send(line.clone()).is_ok());
    }

    /// An app that plays comes first, and one that is paused gives way to Sendspin.
    fn shows_app(&self) -> bool {
        self.app_music.as_ref().is_some_and(|(app, _)| app.playing || !self.sendspin.playing)
    }

    /// Brings what plays up to date. Returns it if it has changed.
    fn update_playback(&mut self) -> Option<PlaybackState> {
        let (state, cover) = match &self.app_music {
            Some(music) if self.shows_app() => music.clone(),
            _ => (self.sendspin.clone(), self.sendspin_cover.clone()),
        };
        let changed = self.playback != state;
        if changed {
            self.playback = state.clone();
            self.send(&Event::Playback(state.clone()));
        }
        if self.cover != cover {
            self.cover.clone_from(&cover);
            self.send(&Event::Cover { image: cover });
        }
        changed.then_some(state)
    }

    fn app_events(&self) -> Vec<Event> {
        let mut events = vec![Event::Apps { apps: self.apps.clone() }];
        events.extend(self.properties.iter().map(|((app, global), values)| Event::AppProperties { app: app.clone(), global: global.clone(), values: values.clone() }));
        events.extend(self.views.iter().map(|((app, view), root)| Event::AppView { app: app.clone(), view: view.clone(), root: Some(root.clone()) }));
        events.extend(self.dialogs.iter().map(|(app, dialog)| Event::AppDialog { app: app.clone(), dialog: dialog.clone() }));
        events
    }
}

pub struct Service {
    folder: PathBuf,
    /// Has the sockets.
    home: PathBuf,
    /// The data moves only once.
    moving: AtomicBool,
    settings: Mutex<Settings>,
    satellite: Mutex<Option<Satellite>>,
    sendspin: Mutex<Option<Sendspin>>,
    /// Someone talks with the assistant, so music plays quietly.
    ducked: Arc<AtomicBool>,
    /// A notification sound plays without the satellite.
    chiming: AtomicBool,
    /// For the browsers of phones.
    pages: Pages,
    /// The page that takes a notification sound.
    upload: Mutex<Option<Page>>,
    displays: Mutex<Displays>,
    /// What Home Assistant plays here by its address.
    own_music: Mutex<Option<OwnMusic>>,
    /// The videos that are heard, by number, and the last number.
    films: Mutex<(u64, Vec<(u64, UnixStream)>)>,
    apps: Apps,
}

impl Service {
    /// Starts everything in background threads.
    pub fn start(folder: &Path) -> std::result::Result<Arc<Self>, Box<dyn std::error::Error>> {
        Self::start_in(folder, folder)
    }

    /// With the data in another folder than the sockets.
    pub fn start_in(folder: &Path, home: &Path) -> std::result::Result<Arc<Self>, Box<dyn std::error::Error>> {
        let listener = listen(&socket_path(home))?;
        let films = listen(&film_socket_path(home))?;
        let settings = Settings::load(folder).map_err(|error| format!("Could not read the settings: {error}"))?;
        let (lines, log) = mpsc::channel();
        logging::init(&settings.log_level, lines);
        let (apps, host) = Apps::new(folder, home).map_err(|error| format!("Could not open the folder of the apps: {error}"))?;
        let pages = Pages::new(settings.upload_port);
        let service = Arc::new(Self { folder: folder.to_owned(), home: home.to_owned(), moving: AtomicBool::default(), pages, settings: Mutex::new(settings), satellite: Mutex::default(), sendspin: Mutex::default(), ducked: Arc::default(), chiming: AtomicBool::default(), upload: Mutex::default(), displays: Mutex::default(), own_music: Mutex::default(), films: Mutex::default(), apps });

        let logged = service.clone();
        thread::spawn(move || {
            for line in log {
                let mut displays = logged.displays.lock().unwrap();
                displays.send(&line);
                displays.log.push_back(line);
                if displays.log.len() > KEPT_LINES {
                    displays.log.pop_front();
                }
            }
        });
        service.start_voice(&mut service.satellite.lock().unwrap());
        service.start_sendspin();
        host.run(service.clone());
        let remote = service.settings.lock().unwrap().remote.clone();
        if remote.enabled && let Err(error) = remote::start(service.clone(), remote) {
            log::error!("{error}");
        }
        let heard = service.clone();
        thread::spawn(move || {
            for stream in films.incoming().filter_map(Result::ok) {
                let service = heard.clone();
                thread::spawn(move || service.play_film(stream));
            }
        });
        let served = service.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => served.connect(stream),
                    Err(error) => {
                        log::error!("Could not accept a display: {error}");
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        });
        Ok(service)
    }

    // Displays

    fn connect(self: &Arc<Self>, stream: UnixStream) {
        let service = self.clone();
        thread::spawn(move || {
            if let Err(error) = service.serve(stream) {
                log::debug!("Lost a display: {error}");
            }
        });
    }

    fn serve(self: &Arc<Self>, stream: UnixStream) -> Result<()> {
        let mut writer = stream.try_clone()?;
        writer.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let (sender, lines) = mpsc::sync_channel::<String>(BACKLOG);
        let settings = self.shown_settings();
        let id = {
            let mut displays = self.displays.lock().unwrap();
            let first = [settings, Event::Voice(displays.voice.clone()), Event::Playback(displays.playback.clone()), Event::Cover { image: displays.cover.clone() }];
            for event in first.iter().chain(&displays.log).chain(&displays.app_events()) {
                // The queue is empty and longer than all of this.
                let _ = sender.try_send(to_line(event));
            }
            displays.last_id += 1;
            let id = displays.last_id;
            displays.connected.push((id, sender));
            id
        };
        thread::spawn(move || {
            for line in lines {
                if writer.write_all(line.as_bytes()).is_err() {
                    break;
                }
            }
            // Ends the reading below as well.
            let _ = writer.shutdown(Shutdown::Both);
        });
        let read = || -> Result<()> {
            for line in BufReader::new(&stream).lines() {
                match from_line(&line?) {
                    Ok(request) => self.handle(request),
                    Err(error) => log::warn!("The display sent something unknown: {error}"),
                }
            }
            Ok(())
        };
        let result = read();
        self.displays.lock().unwrap().connected.retain(|(display, _)| *display != id);
        result
    }

    fn handle(self: &Arc<Self>, request: Request) {
        match request {
            Request::Tap => {
                if let Some(satellite) = &*self.satellite.lock().unwrap() {
                    satellite.tap();
                }
            }
            Request::EndOfSpeech => self.tell_satellite(Satellite::end_speech),
            Request::SetVoice(choices) => {
                let mut satellite = self.satellite.lock().unwrap();
                self.change_settings(|settings| settings.voice.choose(choices));
                let settings = self.settings.lock().unwrap().voice.clone();
                match &*satellite {
                    Some(running) if settings.enabled => running.change_settings(settings),
                    Some(_) => drop(satellite.take()),
                    None => self.start_voice(&mut satellite),
                }
                drop(satellite);
                self.tell_player(sendspin::Command::Speaker(self.settings.lock().unwrap().voice.speaker.clone()));
            }
            Request::SetPlayer(choices) => self.choose_player(choices),
            Request::SetVolumes(volumes) => self.choose_volumes(volumes),
            Request::Chime => self.chime(),
            Request::Upload { open } => self.offer_upload(open),
            Request::ChooseSound { path } => {
                // In its own thread, because a disk can be slow.
                let service = self.clone();
                thread::spawn(move || service.choose_sound(Path::new(&path)));
            }
            Request::ResetSound => {
                self.change_settings(|settings| settings.notification_sound.clear());
                self.chime();
            }
            Request::Playback { command } => {
                if command == PlaybackCommand::Play {
                    self.end_silence();
                }
                self.control_playback(command);
            }
            Request::App { app, command } => self.apps.tell(Message::Command(app, command)),
            Request::MoveData { folder } => {
                let service = self.clone();
                thread::spawn(move || service.move_data(&folder));
            }
            Request::ListDevices => {
                // In its own thread, because some sound drivers answer slowly.
                let service = self.clone();
                thread::spawn(move || {
                    let (microphones, speakers) = voice::sound_devices();
                    service.displays.lock().unwrap().send(&Event::Devices { microphones, speakers });
                });
            }
            Request::HomeAssistant { address } => {
                // The token may be new even if the address is not.
                self.apps.tell(Message::HomeChanged);
                if self.settings.lock().unwrap().home_assistant_url != address {
                    self.change_settings(|settings| settings.home_assistant_url.clone_from(&address));
                    if let Some(satellite) = &*self.satellite.lock().unwrap() {
                        satellite.change_home_assistant(address);
                    }
                }
            }
            Request::LogLevel { level } => {
                logging::set_level(&level);
                if self.settings.lock().unwrap().log_level != level {
                    self.change_settings(|settings| settings.log_level = level);
                }
            }
        }
    }

    // Settings

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let saved = {
            let mut settings = self.settings.lock().unwrap();
            change(&mut settings);
            settings.save(&self.folder)
        };
        if let Err(error) = saved {
            log::error!("Could not save the settings: {error}");
        }
        let shown = self.shown_settings();
        self.displays.lock().unwrap().send(&shown);
        self.apps.tell(Message::Volumes(self.volumes()));
    }

    pub(crate) fn volumes(&self) -> Volumes {
        let settings = self.settings.lock().unwrap();
        Volumes { media: percent(settings.voice.media_volume), assistant: percent(settings.voice.volume), notification: percent(settings.notification_volume) }
    }

    fn shown_settings(&self) -> Event {
        let settings = self.settings.lock().unwrap();
        Event::Settings(ServiceSettings {
            version: VERSION,
            choices: settings.voice.choices(),
            wake_words: voice::WAKE_WORDS.iter().map(|word| WakeWord { id: word.id.into(), phrase: word.phrase.into() }).collect(),
            name: settings.voice.name.clone(),
            port: settings.voice.port,
            key: settings.voice.key.clone(),
            mac: settings.voice.mac.clone(),
            player: PlayerChoices { enabled: settings.sendspin.enabled, delay: settings.sendspin.delay },
            volumes: Volumes { media: percent(settings.voice.media_volume), assistant: percent(settings.voice.volume), notification: percent(settings.notification_volume) },
            notification_sound: settings.notification_sound.clone(),
        })
    }

    /// Everything that uses the files ends first, and the program starts anew with them in their new place.
    fn move_data(&self, chosen: &str) {
        if self.moving.swap(true, Ordering::Relaxed) {
            return;
        }
        // On Android this runs inside the app of the display, which cannot start itself again.
        let target = if cfg!(target_os = "android") { Err("Android decides where apps keep their data".into()) } else { relocate::prepare(&self.folder, &self.home, chosen) };
        let tell = |problem: String| self.displays.lock().unwrap().send(&Event::DataMoved { problem });
        let target = match target {
            Ok(target) => target,
            Err(problem) => {
                self.moving.store(false, Ordering::Relaxed);
                return tell(problem);
            }
        };
        self.stop_apps();
        *self.upload.lock().unwrap() = None;
        let player = self.sendspin.lock().unwrap().take();
        drop(player);
        let satellite = self.satellite.lock().unwrap().take();
        drop(satellite);
        // Nobody can save them from now on.
        let _settings = self.settings.lock().unwrap();
        match relocate::move_data(&self.folder, &self.home, &target) {
            Ok(()) => {
                log::info!("The data is in {} now", target.display());
                tell(String::new());
            }
            Err(problem) => {
                log::error!("{problem}");
                tell(problem);
            }
        }
        // For the displays to hear of it.
        thread::sleep(Duration::from_millis(300));
        let program = std::env::current_exe().map(|program| Command::new(program).args(std::env::args_os().skip(1)).exec());
        log::error!("Could not start again: {program:?}");
        // systemd does it.
        std::process::exit(1);
    }

    // Voice

    fn start_voice(self: &Arc<Self>, satellite: &mut Option<Satellite>) {
        let (settings, home_assistant) = {
            let settings = self.settings.lock().unwrap();
            (settings.voice.clone(), settings.home_assistant_url.clone())
        };
        if !settings.enabled {
            return;
        }
        match Satellite::start(self.clone(), settings, home_assistant, self.folder.clone()) {
            Ok(started) => {
                started.show_entities(self.apps.entities());
                started.show_playback(self.displays.lock().unwrap().playback.clone());
                *satellite = Some(started);
            }
            Err(error) => log::error!("{error}"),
        }
    }

    pub(crate) fn show_voice(&self, state: VoiceState) {
        let mut displays = self.displays.lock().unwrap();
        if displays.voice != state {
            displays.voice = state.clone();
            displays.send(&Event::Voice(state));
        }
    }

    /// Home Assistant changed the wake word or the volume of the music.
    pub(crate) fn keep_voice(&self, wake_word: String, volume: f32) {
        self.change_settings(|settings| (settings.voice.wake_word, settings.voice.media_volume) = (wake_word, volume));
        self.tell_player(sendspin::Command::Volume(percent(volume)));
    }

    pub(crate) fn choose_volumes(self: &Arc<Self>, volumes: Volumes) {
        let old = {
            let settings = self.settings.lock().unwrap();
            (percent(settings.voice.media_volume), percent(settings.notification_volume))
        };
        self.change_settings(|settings| {
            (settings.voice.media_volume, settings.voice.volume, settings.notification_volume) = (share(volumes.media), share(volumes.assistant), share(volumes.notification));
        });
        self.tell_satellite(|satellite| satellite.change_volumes(share(volumes.assistant), share(volumes.media)));
        if volumes.media != old.0 {
            self.tell_player(sendspin::Command::Volume(volumes.media.min(100)));
            // Whoever sets the volume here wants to hear something.
            self.tell_player(sendspin::Command::Mute(false));
        }
        if volumes.notification != old.1 {
            self.chime();
        }
    }

    /// For the remote control, which sets this one alone.
    pub(crate) fn choose_media_volume(self: &Arc<Self>, volume: u8) {
        let volumes = {
            let settings = self.settings.lock().unwrap();
            Volumes { media: volume, assistant: percent(settings.voice.volume), notification: percent(settings.notification_volume) }
        };
        self.choose_volumes(volumes);
    }

    // Notification sound

    fn chime(self: &Arc<Self>) {
        let (volume, own, speaker) = {
            let settings = self.settings.lock().unwrap();
            (settings.notification_volume, !settings.notification_sound.is_empty(), settings.voice.speaker.clone())
        };
        if volume == 0. {
            return;
        }
        let read = || fs::read(self.folder.join(SOUND_FILE)).map_err(|error| log::error!("Could not read the notification sound: {error}")).ok();
        let file = if own { read() } else { None };
        // The satellite keeps the speaker open, and not every speaker can be opened twice.
        if let Some(satellite) = &*self.satellite.lock().unwrap() {
            return satellite.chime(file, volume);
        }
        if self.chiming.swap(true, Ordering::Relaxed) {
            return;
        }
        let service = self.clone();
        thread::spawn(move || {
            service.duck(true);
            match Speaker::open(&speaker).and_then(|speaker| speaker.play_chime(file, volume).map(|()| speaker)) {
                Ok(speaker) => {
                    while speaker.is_chiming() {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                Err(error) => log::error!("{error}"),
            }
            service.duck(false);
            service.chiming.store(false, Ordering::Relaxed);
        });
    }

    fn offer_upload(self: &Arc<Self>, open: bool) {
        let mut upload = self.upload.lock().unwrap();
        // Closes an earlier page first.
        *upload = None;
        let mut problem = String::new();
        if open {
            let (taker, ender) = (self.clone(), self.clone());
            let plan = Plan {
                content: Content::File {
                    title: "Notification sound".into(),
                    text: "Choose a sound for the display: MP3, M4A, WAV, FLAC or OGG, up to 10 MB. It plays for at most 30 seconds.".into(),
                    extensions: SOUND_EXTENSIONS.map(str::to_owned).to_vec(),
                },
                max_bytes: MAX_SOUND_BYTES,
                incoming: self.folder.join("incoming"),
                patience: UPLOAD_PATIENCE,
                take: Box::new(move |sent| {
                    let Sent::File { name, path, .. } = sent else { return Err("This page takes files only".into()) };
                    taker.take_sound(name, fs::read(path).map_err(|error| format!("The file did not arrive: {error}"))?)?;
                    // One is enough.
                    taker.offer_upload(false);
                    Ok(serde_json::Value::Null)
                }),
                ended: Box::new(move || ender.end_upload()),
            };
            match self.pages.open(plan) {
                Ok(started) => *upload = Some(started),
                Err(error) => {
                    log::error!("{error}");
                    problem = error;
                }
            }
        }
        let address = upload.as_ref().map(|upload| upload.address.clone()).unwrap_or_default();
        self.displays.lock().unwrap().send(&Event::Upload { address, problem });
    }

    fn end_upload(self: &Arc<Self>) {
        // The display may have opened a new page meanwhile.
        if self.upload.lock().unwrap().as_ref().is_some_and(Page::is_over) {
            self.offer_upload(false);
        }
    }

    pub(crate) fn open_page(&self, plan: Plan) -> std::result::Result<Page, String> {
        self.pages.open(plan)
    }

    /// Takes a copy, so that the file can go.
    fn choose_sound(self: &Arc<Self>, path: &Path) {
        let read = || {
            if fs::metadata(path).map_err(|error| error.to_string())?.len() > MAX_SOUND_BYTES {
                return Err("This file is larger than 10 MB.".to_owned());
            }
            fs::read(path).map_err(|error| error.to_string())
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Err(problem) = read().and_then(|sound| self.take_sound(name, sound)) {
            log::error!("{}: {problem}", path.display());
            self.displays.lock().unwrap().send(&Event::Upload { address: String::new(), problem });
        }
    }

    fn take_sound(self: &Arc<Self>, name: String, sound: Vec<u8>) -> std::result::Result<(), String> {
        voice::check_sound(sound.clone())?;
        write_private(&self.folder.join(SOUND_FILE), &sound).map_err(|error| format!("Could not save the sound: {error}"))?;
        log::info!("New notification sound: {name}");
        self.change_settings(|settings| settings.notification_sound = name);
        self.chime();
        Ok(())
    }

    // Sendspin

    fn start_sendspin(self: &Arc<Self>) {
        let settings = self.settings.lock().unwrap().clone();
        if !settings.sendspin.enabled {
            return;
        }
        match Sendspin::start(self.clone(), &settings, &self.folder, self.ducked.clone()) {
            Ok(started) => *self.sendspin.lock().unwrap() = Some(started),
            Err(error) => log::error!("{error}"),
        }
    }

    fn tell_player(&self, command: sendspin::Command) {
        if let Some(sendspin) = &*self.sendspin.lock().unwrap() {
            sendspin.tell(command);
        }
    }

    fn choose_player(self: &Arc<Self>, choices: PlayerChoices) {
        let was_enabled = self.settings.lock().unwrap().sendspin.enabled;
        let delay = choices.delay.min(5000);
        self.change_settings(|settings| (settings.sendspin.enabled, settings.sendspin.delay) = (choices.enabled, delay));
        self.tell_player(sendspin::Command::Delay(delay));
        if choices.enabled && !was_enabled {
            self.start_sendspin();
        } else if !choices.enabled {
            // Stopping waits for the player's thread, which must be able to get at the others meanwhile.
            let stopped = self.sendspin.lock().unwrap().take();
            drop(stopped);
        }
    }

    fn tell_satellite(&self, tell: impl FnOnce(&Satellite)) {
        if let Some(satellite) = &*self.satellite.lock().unwrap() {
            tell(satellite);
        }
    }

    pub(crate) fn control_playback(&self, command: PlaybackCommand) {
        if self.displays.lock().unwrap().shows_app() {
            self.apps.tell(Message::Playback(command));
        } else {
            self.tell_player(sendspin::Command::Playback(command));
        }
    }

    /// Has one display do this, because two would do it twice. Returns false without any.
    pub(crate) fn ask_display(&self, event: &Event) -> bool {
        let line = to_line(event);
        self.displays.lock().unwrap().connected.iter().rev().any(|(_, display)| display.try_send(line.clone()).is_ok())
    }

    /// Someone wants to hear something again after "shut up".
    pub(crate) fn end_silence(&self) {
        self.tell_satellite(Satellite::end_silence);
    }

    /// For whatever plays here: a sound from Home Assistant first, then Sendspin.
    pub(crate) fn control_music(&self, command: PlaybackCommand) {
        match &*self.satellite.lock().unwrap() {
            Some(satellite) => satellite.control_music(command),
            None => self.control_playback(command),
        }
    }

    /// Plays a sound by its address. Returns false without a satellite, which would play it.
    pub(crate) fn play_address(&self, address: String) -> bool {
        let satellite = self.satellite.lock().unwrap();
        if let Some(satellite) = &*satellite {
            satellite.play_address(address);
        }
        satellite.is_some()
    }

    pub(crate) fn show_own_music(&self, music: Option<OwnMusic>) {
        *self.own_music.lock().unwrap() = music;
    }

    pub(crate) fn music(&self) -> Music {
        let own = self.own_music.lock().unwrap().clone();
        let volume = percent(self.settings.lock().unwrap().voice.media_volume);
        Music { own, sendspin: self.displays.lock().unwrap().playback.clone(), volume }
    }

    pub(crate) fn mute_player(&self, muted: bool) {
        self.tell_player(sendspin::Command::Mute(muted));
    }

    pub(crate) fn duck(&self, ducked: bool) {
        self.ducked.store(ducked, Ordering::Relaxed);
    }

    /// From Sendspin.
    pub(crate) fn show_playback(&self, state: PlaybackState) {
        let (changed, starts, outplayed) = {
            let mut displays = self.displays.lock().unwrap();
            let starts = state.playing && !displays.sendspin.playing;
            let outplayed = starts && displays.app_music.is_some();
            displays.sendspin = state;
            (displays.update_playback(), starts, outplayed)
        };
        if starts {
            self.end_films();
        }
        if outplayed {
            // The newest music wins.
            self.apps.tell(Message::Outplayed);
        }
        if let Some(state) = changed {
            self.tell_satellite(|satellite| satellite.show_playback(state));
        }
    }

    /// From Sendspin.
    pub(crate) fn show_cover(&self, image: &[u8]) {
        let mut displays = self.displays.lock().unwrap();
        if displays.sendspin_cover != image {
            displays.sendspin_cover = image.to_vec();
            displays.update_playback();
        }
    }

    // Apps

    pub(crate) fn show_apps(&self, apps: Vec<AppInfo>) {
        let mut displays = self.displays.lock().unwrap();
        displays.apps.clone_from(&apps);
        displays.properties.retain(|(app, _), _| apps.iter().any(|known| known.id == *app));
        displays.send(&Event::Apps { apps });
    }

    pub(crate) fn show_app_view(&self, app: String, view: String, root: Option<Node>) {
        let mut displays = self.displays.lock().unwrap();
        let place = (app.clone(), view.clone());
        match &root {
            Some(root) => drop(displays.views.insert(place, root.clone())),
            None => drop(displays.views.remove(&place)),
        }
        displays.send(&Event::AppView { app, view, root });
    }

    pub(crate) fn show_app_properties(&self, app: String, global: String, values: serde_json::Map<String, Value>) {
        let mut displays = self.displays.lock().unwrap();
        displays.properties.entry((app.clone(), global.clone())).or_default().extend(values.clone());
        displays.send(&Event::AppProperties { app, global, values });
    }

    pub(crate) fn show_dialog(&self, app: String, dialog: DialogRequest) {
        let mut displays = self.displays.lock().unwrap();
        displays.dialogs.push((app.clone(), dialog.clone()));
        displays.send(&Event::AppDialog { app, dialog });
    }

    pub(crate) fn close_dialog(&self, app: String, dialog: u64) {
        let mut displays = self.displays.lock().unwrap();
        displays.dialogs.retain(|(_, open)| open.id != dialog);
        displays.send(&Event::AppDialogClosed { app, dialog });
    }

    pub(crate) fn app_notification(&self, title: String, message: String, tag: String) {
        self.displays.lock().unwrap().send(&Event::AppNotification { title, message, tag });
    }

    /// What an app plays, with its cover.
    pub(crate) fn show_app_music(&self, music: Option<(PlaybackState, Vec<u8>)>) {
        let changed = {
            let mut displays = self.displays.lock().unwrap();
            displays.app_music = music;
            displays.update_playback()
        };
        if let Some(state) = changed {
            self.tell_satellite(|satellite| satellite.show_playback(state));
        }
    }

    /// Plays the sound of a video until the display or other music ends it.
    fn play_film(&self, stream: UnixStream) {
        let Ok(ender) = stream.try_clone() else { return };
        let (film, source) = film::film();
        // The newest music wins.
        self.apps.tell(Message::Outplayed);
        self.pause_sendspin();
        let number = {
            let mut films = self.films.lock().unwrap();
            films.0 += 1;
            let number = films.0;
            films.1.push((number, ender));
            number
        };
        // Without a satellite this drops the source, which ends the film as well.
        self.tell_satellite(|satellite| satellite.play_film(source));
        film.feed(stream);
        self.films.lock().unwrap().1.retain(|(other, _)| *other != number);
    }

    /// Other music starts. The videos go on without their sound.
    pub(crate) fn end_films(&self) {
        for (_, stream) in self.films.lock().unwrap().1.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(crate) fn pause_sendspin(&self) {
        if self.displays.lock().unwrap().sendspin.playing {
            self.tell_player(sendspin::Command::Playback(PlaybackCommand::Pause));
        }
    }

    /// Returns false without a satellite, which would play it.
    pub(crate) fn play_app_sound(&self, sound: AppSound) -> bool {
        let satellite = self.satellite.lock().unwrap();
        if let Some(satellite) = &*satellite {
            satellite.play_app_sound(sound);
        }
        satellite.is_some()
    }

    pub(crate) fn stop_app_sound(&self, number: u64) {
        self.tell_satellite(|satellite| satellite.stop_app_sound(number));
    }

    pub(crate) fn control_speaker(&self, command: PlaybackCommand) {
        self.tell_satellite(|satellite| satellite.control_music(command));
    }

    /// From the speaker, about the sound of an app.
    pub(crate) fn follow_app_sound(&self, number: u64, sounding: Option<crate::apps::Sounding>) {
        self.apps.tell(Message::Sound(number, sounding));
    }

    pub(crate) fn show_entities(&self, entities: Vec<AppEntity>) {
        self.tell_satellite(|satellite| satellite.show_entities(entities));
    }

    pub(crate) fn show_entity_state(&self, key: u32, state: Value) {
        self.tell_satellite(|satellite| satellite.show_entity_state(key, state));
    }

    /// Home Assistant wants to change an app's entity.
    pub(crate) fn command_entity(&self, key: u32, value: Value) {
        self.apps.tell(Message::Entity(key, value));
    }

    /// Whose voice command this is, if it is one.
    pub(crate) fn find_command(&self, text: &str, phrase: &str, apps_only: bool) -> Option<Found> {
        self.apps.find_command(text, phrase, apps_only)
    }

    /// What one of Rosebush's own voice commands means now.
    pub(crate) fn read_command(&self, command: &sentences::Command) -> Option<Order> {
        commands::read(command, &chrono::Local::now(), apps::read_format(&self.folder).unwrap_or_default().use_24_hour)
    }

    /// The app that has the alarms, while it runs.
    pub(crate) fn alarm_app(&self) -> Option<String> {
        self.displays.lock().unwrap().apps.iter().find(|app| app.alarms && app.status == AppStatus::Running).map(|app| app.id.clone())
    }

    /// An alarm is on the screen for as long as it rings.
    pub(crate) fn alarm_rings(&self) -> bool {
        let app = self.alarm_app();
        self.displays.lock().unwrap().dialogs.iter().any(|(owner, dialog)| dialog.alert && Some(owner) == app.as_ref())
    }

    /// The address of a sound in which the assistant says this.
    pub(crate) fn speech(&self, text: &str) -> std::result::Result<String, String> {
        apps::speech(&self.folder, text)
    }

    pub(crate) fn tell_apps(&self, message: Message) {
        self.apps.tell(message);
    }

    /// Whether an app may use the voice now. It never interrupts a conversation.
    pub(crate) fn can_talk(&self) -> std::result::Result<(), String> {
        if self.satellite.lock().unwrap().is_none() {
            return Err("Turn on the voice satellite in Settings, Voice. It owns the speaker and the microphone".into());
        }
        if self.displays.lock().unwrap().voice.phase != VoicePhase::Idle {
            return Err("Someone talks with the assistant".into());
        }
        Ok(())
    }

    pub(crate) fn can_listen(&self) -> std::result::Result<(), String> {
        self.can_talk()?;
        if self.settings.lock().unwrap().voice.microphone_muted { Err("The microphone is muted".into()) } else { Ok(()) }
    }

    pub(crate) fn say(&self, address: String, text: String) -> std::result::Result<(), String> {
        self.can_talk()?;
        self.tell_satellite(|satellite| satellite.say(address, text));
        Ok(())
    }

    /// Opens the microphone for one sentence. Dropping the result closes it.
    pub(crate) fn dictate(&self) -> std::result::Result<Receiver<Dictated>, String> {
        self.can_listen()?;
        let (sender, receiver) = mpsc::channel();
        self.tell_satellite(|satellite| satellite.dictate(sender));
        Ok(receiver)
    }

    #[cfg(test)]
    pub(crate) fn app_entities(&self) -> Vec<AppEntity> {
        self.apps.entities()
    }

    /// Ends the programs of all apps.
    pub fn stop_apps(&self) {
        self.apps.stop();
    }

    /// The Sendspin server changed the volume or the delay, or something here did.
    pub(crate) fn keep_player(&self, volume: u8, delay: u16) {
        let (old, voice) = {
            let settings = self.settings.lock().unwrap();
            ((percent(settings.voice.media_volume), settings.sendspin.delay), settings.voice.volume)
        };
        if old == (volume, delay) {
            return;
        }
        self.change_settings(|settings| {
            settings.sendspin.delay = delay;
            if volume != old.0 {
                settings.voice.media_volume = share(volume);
            }
        });
        if volume != old.0 {
            self.tell_satellite(|satellite| satellite.change_volumes(voice, share(volume)));
        }
    }

    pub(crate) fn keep_last_server(&self, server: &str) {
        if self.settings.lock().unwrap().sendspin.last_server != server {
            self.change_settings(|settings| settings.sendspin.last_server = server.to_owned());
        }
    }

    /// Opens a speaker without a microphone running. On macOS both on one device can lock up.
    pub(crate) fn open_speaker<T>(&self, open: impl FnOnce() -> T) -> T {
        let _resume = if cfg!(target_os = "macos") { self.satellite.lock().unwrap().as_ref().map(Satellite::release_microphone) } else { None };
        open()
    }
}

pub(crate) fn share(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.
}

/// A volume from 0 to 1 in whole percent.
pub(crate) fn percent(volume: f32) -> u8 {
    (volume.clamp(0., 1.) * 100.).round() as u8
}

fn listen(path: &Path) -> Result<UnixListener> {
    if UnixStream::connect(path).is_ok() {
        return Err(Error::new(ErrorKind::AddrInUse, "rosebush is already running"));
    }
    if let Some(folder) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    // Nobody answers, so this is left over from an earlier run.
    let _ = fs::remove_file(path);
    UnixListener::bind(path).map_err(|error| Error::new(error.kind(), format!("Could not open {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosebush_protocol::VoiceChoices;

    struct Display(BufReader<UnixStream>);

    impl Display {
        fn connect(folder: &Path) -> Self {
            let stream = UnixStream::connect(socket_path(folder)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            Self(BufReader::new(stream))
        }

        fn wait_for<T>(&mut self, wanted: impl Fn(Event) -> Option<T>) -> T {
            loop {
                let mut line = String::new();
                assert!(self.0.read_line(&mut line).unwrap() > 0, "the service hung up");
                if let Some(found) = wanted(from_line(&line).unwrap()) {
                    return found;
                }
            }
        }

        fn settings(&mut self) -> ServiceSettings {
            self.wait_for(|event| if let Event::Settings(settings) = event { Some(settings) } else { None })
        }
    }

    #[test]
    fn serves_displays_that_come_and_go() {
        let folder = std::env::temp_dir().join(format!("rosebush-{}", std::process::id()));
        let mut settings = Settings::default();
        settings.voice.enabled = false;
        settings.sendspin.enabled = false;
        settings.save(&folder).unwrap();
        let service = Service::start(&folder).unwrap();
        assert!(Service::start(&folder).is_err_and(|error| error.to_string().contains("already running")));
        assert_eq!(fs::metadata(socket_path(&folder).parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

        let (mut one, mut two) = (Display::connect(&folder), Display::connect(&folder));
        assert_eq!((one.settings().version, two.settings().key), (VERSION, settings.voice.key.clone()));

        // What one display changes, the other one sees, and nonsense does no harm.
        let choices = VoiceChoices { wake_word: "alexa".into(), microphone_muted: true, ..Default::default() };
        let mut stream = one.0.get_ref();
        stream.write_all(b"nonsense\n").unwrap();
        stream.write_all(to_line(&Request::SetVoice(choices.clone())).as_bytes()).unwrap();
        assert_eq!(two.settings().choices, choices);
        assert_eq!(Settings::load(&folder).unwrap().voice.wake_word, "alexa");
        drop((one, two));
        while !service.displays.lock().unwrap().connected.is_empty() {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Display::connect(&folder).settings().choices, choices);
        fs::remove_dir_all(folder).unwrap();
    }
}
