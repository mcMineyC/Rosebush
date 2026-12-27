//! Makes this display a voice satellite. Home Assistant sees an ESPHome device with a
//! microphone, a speaker and wake words, and runs the speech recognition and the replies.
//! Follows https://github.com/OHF-Voice/linux-voice-assistant.
mod api;
mod audio;
mod proto;
mod timers;
mod wake;

use crate::Service;
use crate::apps::{Found, Message as AppMessage, Sounding};
use crate::commands::Order;
use crate::sentences::Command;
use crate::film::FilmSound;
use crate::remote::OwnMusic;
use crate::service::{percent, share};
use api::{Connection, kind};
use audio::{Block, Microphone};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use proto::{Message, Writer};
use rosebush_protocol::apps::{Entity, EntityKind};
use rosebush_protocol::{Event as ScreenEvent, PlaybackCommand, PlaybackState, VoiceChoices, VoicePhase, VoiceState, VolumeChange};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use timers::{Due, Timers};
pub use audio::{DUCKED, Speaker, check_sound, devices as sound_devices, output_device};
pub use wake::WAKE_WORDS;

const TAP_SOUND: &[u8] = include_bytes!("../../../assets/voice/sounds/start_listening_button.flac");
const TIMER_SOUND: &[u8] = include_bytes!("../../../assets/voice/sounds/timer_finished.flac");

const MEDIA_PLAYER_KEY: u32 = 1;
/// Text sensors that tell Home Assistant what plays through Sendspin: key, id and name.
const TRACK_SENSORS: [(u32, &str, &str); 3] = [(2, "media_title", "Media title"), (3, "media_artist", "Media artist"), (4, "media_album", "Media album")];
const TICK: Duration = Duration::from_millis(50);
/// Let the end of a reply fade before listening again.
const FOLLOW_UP_DELAY: Duration = Duration::from_millis(500);
/// Home Assistant ends a request well before this; it only guards against a lost answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(60);
const MICROPHONE_RETRY: Duration = Duration::from_secs(10);
const STOP_LIMIT: Duration = Duration::from_secs(3);
/// How long the Sendspin player may take to open the speaker.
const OPENING_LIMIT: Duration = Duration::from_secs(3);
/// How long to wait for more changes before Home Assistant has to connect again.
const RELIST_DELAY: Duration = Duration::from_secs(2);
const NOTE_TIME: Duration = Duration::from_secs(12);
const RINGS: usize = 20;
const TIMER_SNOOZE: Duration = Duration::from_secs(5 * 60);
const MAX_SOUND_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub enabled: bool,
    /// The name of the device in Home Assistant.
    pub name: String,
    pub microphone_muted: bool,
    /// An id from `WAKE_WORDS`, or empty to start by tapping only.
    pub wake_word: String,
    /// Part of the device's name; empty for the default.
    pub microphone: String,
    pub speaker: String,
    /// Replies, announcements and timers.
    pub volume: f32,
    /// Music: Sendspin, and what Home Assistant plays here. This is the one that its media player shows.
    pub media_volume: f32,
    pub port: u16,
    /// Lets Home Assistant find this display by itself.
    pub discoverable: bool,
    /// Identifies this display to Home Assistant. Made up once, then kept.
    pub mac: String,
    /// The encryption key that Home Assistant asks for.
    pub key: String,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        let id = uuid::Uuid::new_v4();
        let id = id.as_bytes();
        Self {
            enabled: true,
            name: "Rosebush".into(),
            microphone_muted: false,
            wake_word: "okay_nabu".into(),
            microphone: String::new(),
            speaker: String::new(),
            volume: 0.7,
            media_volume: 0.7,
            port: 6053,
            discoverable: true,
            // The 2 marks an address that no manufacturer has assigned.
            mac: format!("02:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", id[0], id[1], id[2], id[3], id[4]),
            key: api::new_key(),
        }
    }
}

impl VoiceSettings {
    pub fn choices(&self) -> VoiceChoices {
        VoiceChoices {
            enabled: self.enabled,
            microphone_muted: self.microphone_muted,
            wake_word: self.wake_word.clone(),
            microphone: self.microphone.clone(),
            speaker: self.speaker.clone(),
        }
    }

    pub fn choose(&mut self, choices: VoiceChoices) {
        self.enabled = choices.enabled;
        self.microphone_muted = choices.microphone_muted;
        self.wake_word = choices.wake_word;
        self.microphone = choices.microphone;
        self.speaker = choices.speaker;
    }

    pub fn node_name(&self) -> String {
        format!("rosebush-{}", self.mac.replace(':', "").to_lowercase().split_off(6))
    }
}

/// What a listening app gets.
pub enum Dictated {
    Sound(Block),
    /// Whoever speaks has tapped the screen to say that this was all.
    End,
}

/// A sound that an app plays.
pub struct AppSound {
    pub number: u64,
    pub title: String,
    pub data: Vec<u8>,
    /// Over and over until something stops it.
    pub repeat: bool,
}

/// An app's entity, as Home Assistant sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct AppEntity {
    pub key: u32,
    pub app: String,
    /// With the name of the app.
    pub name: String,
    pub entity: Entity,
}

pub enum Event {
    Connected(Connection),
    Disconnected(usize),
    /// Connection, message number and content.
    Message(usize, u16, Vec<u8>),
    Sound(Block),
    MicrophoneLost(String),
    /// A download for the numbered playback has ended.
    Downloaded(u64, Result<Vec<u8>, String>),
    MusicDownloaded(u64, Result<Vec<u8>, String>),
    /// The talk button: starts listening, or stops whatever is going on.
    Tapped,
    /// Answer what was said so far.
    EndOfSpeech,
    /// From the remote control for the music.
    Music(PlaybackCommand),
    PlayAddress(String),
    PlayAppSound(AppSound),
    StopAppSound(u64),
    PlayFilm(FilmSound),
    /// Speaks for an app, or answers one of Rosebush's own commands: address and text.
    Say(String, String),
    /// An answer that has no sound: the text, and why.
    Unsaid(String, String),
    EndSilence,
    /// An app wants to hear one sentence.
    Dictate(Sender<Dictated>),
    Entities(Vec<AppEntity>),
    EntityState(u32, Value),
    Settings(VoiceSettings),
    /// The address that this display uses for Home Assistant.
    HomeAssistant(String),
    /// What plays through Sendspin.
    Playback(PlaybackState),
    /// Someone changed the volume of voice or music elsewhere.
    Volumes(f32, f32),
    /// Plays this notification sound, or the built-in one, at this volume.
    Chime(Option<Vec<u8>>, f32),
    /// Closes the microphone, answers, and opens it again when the other side has finished.
    ReleaseMicrophone(Sender<()>, Receiver<()>),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    /// The sound before listening plays.
    Starting,
    Listening,
    /// For an app.
    Dictating,
    Thinking,
    /// The reply or an announcement plays, or is still downloading.
    Speaking,
    /// A short pause before listening for the answer to a question.
    FollowUp(Instant),
    Ringing,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u64)]
enum MediaState {
    Idle = 1,
    Playing = 2,
    Paused = 3,
    Announcing = 4,
}

/// The running voice thread. Dropping this closes the microphone and all connections.
pub struct Satellite {
    events: Sender<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Satellite {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
        // A sound driver may hang; that must not keep the service waiting.
        let patience = Instant::now() + STOP_LIMIT;
        while self.thread.as_ref().is_some_and(|thread| !thread.is_finished()) {
            if Instant::now() > patience {
                return log::error!("The voice satellite did not stop in time");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Satellite {
    pub fn start(service: Arc<Service>, settings: VoiceSettings, home_assistant: String, folder: PathBuf) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let server = api::start(&settings, sender.clone())?;
        let discovery = if settings.discoverable {
            announce(&settings).map_err(|error| log::warn!("Home Assistant will not find this display by itself: {error}")).ok()
        } else {
            None
        };
        log::info!("Voice satellite {} is ready on port {}", settings.node_name(), settings.port);
        let events = sender.clone();
        let thread = thread::spawn(move || {
            Engine::new(service, settings, home_assistant, folder, events).run(&receiver);
            drop(server);
            if let Some(discovery) = discovery {
                let _ = discovery.shutdown();
            }
        });
        Ok(Self { events: sender, thread: Some(thread) })
    }

    pub fn tap(&self) {
        let _ = self.events.send(Event::Tapped);
    }

    pub fn end_speech(&self) {
        let _ = self.events.send(Event::EndOfSpeech);
    }

    pub fn control_music(&self, command: PlaybackCommand) {
        let _ = self.events.send(Event::Music(command));
    }

    pub fn play_address(&self, address: String) {
        let _ = self.events.send(Event::PlayAddress(address));
    }

    pub fn play_app_sound(&self, sound: AppSound) {
        let _ = self.events.send(Event::PlayAppSound(sound));
    }

    pub fn play_film(&self, sound: FilmSound) {
        let _ = self.events.send(Event::PlayFilm(sound));
    }

    pub fn stop_app_sound(&self, number: u64) {
        let _ = self.events.send(Event::StopAppSound(number));
    }

    pub fn say(&self, address: String, text: String) {
        let _ = self.events.send(Event::Say(address, text));
    }

    pub fn end_silence(&self) {
        let _ = self.events.send(Event::EndSilence);
    }

    pub fn dictate(&self, listener: Sender<Dictated>) {
        let _ = self.events.send(Event::Dictate(listener));
    }

    pub fn show_entities(&self, entities: Vec<AppEntity>) {
        let _ = self.events.send(Event::Entities(entities));
    }

    pub fn show_entity_state(&self, key: u32, state: Value) {
        let _ = self.events.send(Event::EntityState(key, state));
    }

    pub fn change_home_assistant(&self, address: String) {
        let _ = self.events.send(Event::HomeAssistant(address));
    }

    pub fn show_playback(&self, playback: PlaybackState) {
        let _ = self.events.send(Event::Playback(playback));
    }

    pub fn change_volumes(&self, voice: f32, media: f32) {
        let _ = self.events.send(Event::Volumes(voice, media));
    }

    pub fn chime(&self, file: Option<Vec<u8>>, volume: f32) {
        let _ = self.events.send(Event::Chime(file, volume));
    }

    /// Closes the microphone until the result is dropped.
    pub fn release_microphone(&self) -> Sender<()> {
        let ((released, wait), (resume, finished)) = (mpsc::channel(), mpsc::channel());
        let _ = self.events.send(Event::ReleaseMicrophone(released, finished));
        let _ = wait.recv_timeout(OPENING_LIMIT);
        resume
    }

    pub fn change_settings(&self, settings: VoiceSettings) {
        let _ = self.events.send(Event::Settings(settings));
    }
}

fn announce(settings: &VoiceSettings) -> Result<ServiceDaemon, mdns_sd::Error> {
    let name = settings.node_name();
    let properties = [
        ("version", api::ESPHOME_VERSION),
        ("mac", &settings.mac.replace(':', "").to_lowercase()),
        ("friendly_name", &settings.name),
        ("platform", "HOST"),
        ("board", "host"),
        ("network", "ethernet"),
        ("api_encryption", api::NOISE),
    ];
    let service = ServiceInfo::new("_esphomelib._tcp.local.", &name, &format!("{name}.local."), "", settings.port, &properties[..])?.enable_addr_auto();
    let daemon = ServiceDaemon::new()?;
    daemon.register(service)?;
    Ok(daemon)
}

struct Engine {
    service: Arc<Service>,
    settings: VoiceSettings,
    home_assistant: String,
    folder: PathBuf,
    events: Sender<Event>,
    connections: Vec<Connection>,
    /// The connection that asked for voice, newest last.
    subscribers: Vec<usize>,
    microphone: Option<Microphone>,
    microphone_retry: Option<Instant>,
    /// Why the microphone last failed to open.
    microphone_error: String,
    /// Blocks of pure silence since the microphone opened; `None` once it heard anything.
    silent_blocks: Option<usize>,
    listener: Option<wake::Listener>,
    speaker: Option<Speaker>,
    phase: Phase,
    since: Instant,
    phrase: &'static str,
    /// Sound collected for the next message to Home Assistant.
    outgoing: Vec<u8>,
    /// Numbers playbacks, so that a late download of a stopped one is ignored.
    playback: u64,
    downloading: usize,
    music_playback: u64,
    reply_started: bool,
    announcing: bool,
    playback_failed: bool,
    /// A run is open in Home Assistant.
    run_open: bool,
    /// A stopped run still sends events until it ends.
    ignore_run: bool,
    continue_conversation: bool,
    /// Home Assistant asked something, and listens for the answer.
    answering: bool,
    media_state: MediaState,
    media_playing: bool,
    /// The number of the app's sound that is the music.
    app_sound: Option<u64>,
    /// Its length in seconds, or 0.
    app_length: f64,
    /// The app that hears the microphone.
    dictation: Option<Sender<Dictated>>,
    entities: Vec<AppEntity>,
    /// Home Assistant has to list the entities again, which it does only when it connects.
    relist: Option<Instant>,
    /// The name of what Home Assistant plays here.
    media_title: String,
    sendspin: PlaybackState,
    /// Silences the music only.
    muted: bool,
    /// Silences everything but alarms and timers, after "shut up".
    silent: bool,
    /// As soon as the answer to that is over.
    silent_soon: bool,
    timers: Timers,
    /// What the ringing timer says, while someone talks. It rings on after that unless they stop it.
    interrupted: Option<String>,
    /// The notification sound plays.
    chiming: bool,
    heard: String,
    reply: String,
    note: String,
    note_since: Instant,
}

impl Engine {
    fn new(service: Arc<Service>, settings: VoiceSettings, home_assistant: String, folder: PathBuf, events: Sender<Event>) -> Self {
        let timers = Timers::load(&folder);
        Self {
            service,
            settings,
            home_assistant,
            folder,
            events,
            connections: Vec::new(),
            subscribers: Vec::new(),
            microphone: None,
            microphone_retry: None,
            microphone_error: String::new(),
            silent_blocks: None,
            listener: None,
            speaker: None,
            phase: Phase::Idle,
            since: Instant::now(),
            phrase: "",
            outgoing: Vec::new(),
            playback: 0,
            downloading: 0,
            music_playback: 0,
            reply_started: false,
            announcing: false,
            playback_failed: false,
            run_open: false,
            ignore_run: false,
            continue_conversation: false,
            answering: false,
            media_state: MediaState::Idle,
            media_playing: false,
            app_sound: None,
            app_length: 0.,
            dictation: None,
            entities: Vec::new(),
            relist: None,
            media_title: String::new(),
            sendspin: PlaybackState::default(),
            muted: false,
            silent: false,
            silent_soon: false,
            timers,
            interrupted: None,
            chiming: false,
            heard: String::new(),
            reply: String::new(),
            note: String::new(),
            note_since: Instant::now(),
        }
    }

    fn run(mut self, receiver: &Receiver<Event>) {
        self.show();
        loop {
            match receiver.recv_timeout(TICK) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.advance();
        }
        self.phase = Phase::Idle;
        self.service.duck(false);
        self.service.show_own_music(None);
        self.subscribers.clear();
        self.note.clear();
        self.show();
        for connection in &self.connections {
            connection.send(kind::DISCONNECT_REQUEST, Writer::new());
            connection.close();
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected(connection) => self.connections.push(connection),
            Event::Disconnected(id) => {
                self.connections.retain(|connection| connection.id != id);
                let was_active = self.subscribers.last() == Some(&id);
                self.subscribers.retain(|subscriber| *subscriber != id);
                if was_active {
                    log::info!("Home Assistant left the voice satellite");
                    self.run_open = false;
                    self.ignore_run = false;
                    if !matches!(self.phase, Phase::Idle | Phase::Ringing) {
                        self.go_idle();
                    }
                    self.update_microphone();
                    self.show();
                }
            }
            Event::Message(id, kind, data) => {
                if let (Some(connection), Some(message)) = (self.connections.iter().find(|connection| connection.id == id).cloned(), Message::parse(&data)) {
                    self.message(&connection, kind, &message);
                }
            }
            Event::Sound(block) => self.sound(&block),
            Event::MicrophoneLost(error) => {
                log::error!("The microphone stopped: {error}");
                self.microphone = None;
                self.microphone_retry = Some(Instant::now() + MICROPHONE_RETRY);
                self.set_note(error);
            }
            Event::Downloaded(playback, sound) if playback == self.playback && self.downloading > 0 => {
                self.downloading -= 1;
                if let Err(error) = sound.and_then(|sound| self.speaker()?.say(sound)) {
                    log::error!("{error}");
                    self.set_note(error);
                    self.playback_failed = true;
                }
            }
            Event::MusicDownloaded(playback, sound) if playback == self.music_playback => {
                match sound.and_then(|sound| self.speaker()?.play_music(sound, false)) {
                    Ok(_) => {
                        self.end_app_sound();
                        self.media_playing = true;
                        self.service.end_films();
                        if self.sendspin.playing {
                            self.service.control_playback(PlaybackCommand::Pause);
                        }
                    }
                    Err(error) => log::error!("{error}"),
                }
                self.update_media();
            }
            Event::Downloaded(..) | Event::MusicDownloaded(..) => {}
            Event::Tapped => self.tapped(),
            Event::EndOfSpeech => self.end_speech(),
            Event::Music(command) => {
                if command == PlaybackCommand::Play {
                    self.end_silence();
                }
                self.control_music(command);
                self.update_media();
            }
            Event::PlayAddress(address) => self.play_address(address),
            Event::PlayAppSound(sound) => self.play_app_sound(sound),
            Event::PlayFilm(sound) => {
                match self.speaker() {
                    Ok(speaker) => {
                        speaker.music().pause();
                        speaker.play_film(sound);
                    }
                    Err(error) => log::error!("{error}"),
                }
                self.update_media();
            }
            Event::StopAppSound(number) => {
                if self.app_sound == Some(number) {
                    if let Some(speaker) = &self.speaker {
                        speaker.music().stop();
                    }
                    self.app_sound = None;
                    self.media_playing = false;
                    self.update_media();
                }
            }
            Event::Say(address, text) if self.phase == Phase::Idle => {
                self.heard.clear();
                self.speak(&[address], text);
            }
            Event::Say(..) => {}
            Event::Unsaid(text, error) => {
                log::warn!("Could not say \"{text}\": {error}");
                self.set_note(text);
                if self.silent_soon && self.phase == Phase::Idle {
                    self.silence();
                }
            }
            Event::EndSilence => self.end_silence(),
            // Dropping it tells the app that this did not work.
            Event::Dictate(listener) if self.phase == Phase::Idle && !self.settings.microphone_muted => self.dictate(listener),
            Event::Dictate(_) => {}
            Event::Entities(entities) => self.change_entities(entities),
            Event::EntityState(key, state) => {
                if let Some(known) = self.entities.iter_mut().find(|known| known.key == key) {
                    known.entity.state = state;
                    let known = &*known;
                    self.connections.iter().for_each(|connection| send_entity_state(connection, known));
                }
            }
            Event::Settings(settings) => self.change_settings(settings),
            Event::HomeAssistant(address) => self.home_assistant = address,
            Event::Playback(playback) => self.show_playback(playback),
            Event::Volumes(voice, media) => {
                if (voice, media) != (self.settings.volume, self.settings.media_volume) {
                    self.end_silence();
                }
                // Whoever changes the volume of the music wants to hear it.
                self.muted &= media == self.settings.media_volume;
                (self.settings.volume, self.settings.media_volume) = (voice, media);
                self.apply_volumes();
                self.broadcast_media();
            }
            // It would disturb a conversation, and the microphone would hear it.
            Event::Chime(file, volume) if self.phase == Phase::Idle && !self.chiming && !self.silent => {
                match self.speaker().and_then(|speaker| speaker.play_chime(file, volume)) {
                    Ok(()) => {
                        self.chiming = true;
                        self.duck();
                    }
                    Err(error) => log::error!("{error}"),
                }
            }
            Event::Chime(..) => {}
            Event::ReleaseMicrophone(released, finished) => {
                let was_listening = self.microphone.take().is_some();
                let _ = released.send(());
                let _ = finished.recv_timeout(OPENING_LIMIT);
                if was_listening {
                    self.open_microphone(false);
                }
            }
            Event::Stop => {}
        }
    }

    /// Moves on when a sound has ended or an answer is overdue.
    fn advance(&mut self) {
        let speaking = self.downloading > 0 || self.speaker.as_ref().is_some_and(Speaker::is_speaking);
        match self.phase {
            Phase::Starting if !speaking => self.listen(),
            Phase::Speaking if !speaking => self.finish_speaking(),
            Phase::Ringing if !speaking => self.go_idle(),
            Phase::FollowUp(at) if Instant::now() >= at => self.listen(),
            Phase::Dictating if self.since.elapsed() > ANSWER_LIMIT => self.go_idle(),
            Phase::Listening | Phase::Thinking if self.since.elapsed() > ANSWER_LIMIT => {
                log::error!("Home Assistant did not answer in time");
                self.abort_run();
                self.go_idle();
            }
            _ => {}
        }
        // One at a time.
        if self.phase != Phase::Ringing
            && self.interrupted.is_none()
            && let Some(due) = self.timers.due()
        {
            match due {
                Due::Ring(done) => self.ring(done),
                Due::Missed(name) => {
                    log::warn!("A timer ended while Rosebush was off, too long ago to ring now");
                    self.set_note(format!("The timer for {name} did not ring, because Rosebush was off."));
                }
            }
        }
        if !self.note.is_empty() && self.note_since.elapsed() > NOTE_TIME {
            self.set_note(String::new());
        }
        if self.media_playing && self.speaker.as_ref().is_none_or(|speaker| speaker.music().empty()) {
            self.media_playing = false;
            self.end_app_sound();
            self.update_media();
        }
        if self.relist.is_some_and(|at| Instant::now() >= at) && self.phase == Phase::Idle {
            self.relist = None;
            log::info!("The entities of the apps have changed. Home Assistant connects again to see them");
            for connection in &self.connections {
                connection.send(kind::DISCONNECT_REQUEST, Writer::new());
                connection.close();
            }
        }
        if self.chiming && self.speaker.as_ref().is_none_or(|speaker| !speaker.is_chiming()) {
            self.chiming = false;
            self.duck();
        }
        if self.microphone_retry.is_some_and(|at| Instant::now() >= at) {
            self.microphone_retry = None;
            self.update_microphone();
        }
    }

    // Conversation

    fn set_phase(&mut self, phase: Phase) {
        log::debug!("Voice: {phase:?}");
        self.phase = phase;
        self.since = Instant::now();
        // Timers are loud even after "shut up".
        self.apply_volumes();
        self.duck();
        self.show();
        self.update_media();
    }

    /// Lowers the music while anything else is to be heard.
    fn duck(&mut self) {
        let ducked = self.phase != Phase::Idle || self.chiming;
        if let Some(speaker) = &mut self.speaker {
            speaker.duck(ducked);
        }
        self.service.duck(ducked);
    }

    fn tapped(&mut self) {
        match self.phase {
            Phase::Idle => self.begin(""),
            Phase::Listening | Phase::Thinking => {
                self.abort_run();
                self.go_idle();
            }
            Phase::Speaking => {
                // Cut the reply short, but still tell Home Assistant that it is over.
                self.stop_sound();
                self.continue_conversation = false;
                self.finish_speaking();
            }
            Phase::Dictating => self.go_idle(),
            Phase::Starting | Phase::FollowUp(_) | Phase::Ringing => {
                self.stop_sound();
                self.go_idle();
            }
        }
    }

    fn begin(&mut self, phrase: &'static str) {
        if self.subscribers.is_empty() {
            return self.set_note("Add this display to Home Assistant first. See Settings, Voice.".into());
        }
        if self.settings.microphone_muted {
            return self.set_note("The microphone is muted. See Settings, Voice.".into());
        }
        self.heard.clear();
        self.reply.clear();
        self.note.clear();
        self.continue_conversation = false;
        self.phrase = phrase;
        if !phrase.is_empty() {
            // People go on speaking right after the wake word. A sound would cover their first words.
            return self.listen();
        }
        self.play_bundled(TAP_SOUND);
        self.set_phase(Phase::Starting);
        // Open it now, so that it is ready when the sound ends.
        self.microphone_retry = None;
        self.update_microphone();
        if self.microphone.is_none() {
            self.stop_sound();
            self.go_idle();
        }
    }

    fn listen(&mut self) {
        let Some(connection) = self.subscriber() else { return self.go_idle() };
        self.answering = matches!(self.phase, Phase::FollowUp(_));
        self.outgoing.clear();
        self.run_open = true;
        self.reply_started = false;
        self.heard.clear();
        // Without a volume here Home Assistant multiplies the sound by zero.
        let sound = Writer::new().float(3, 1.);
        connection.send(kind::VOICE_REQUEST, Writer::new().bool(1, true).message(4, sound).string(5, self.phrase));
        self.set_phase(Phase::Listening);
        self.update_microphone();
    }

    /// Ends the recording as if silence had followed, so that the answer comes now.
    fn end_speech(&mut self) {
        if let Some(listener) = self.dictation.take() {
            let _ = listener.send(Dictated::End);
            return self.go_idle();
        }
        if self.phase != Phase::Listening {
            return;
        }
        let sound = std::mem::take(&mut self.outgoing);
        if let Some(connection) = self.subscriber() {
            if !sound.is_empty() {
                connection.send(kind::VOICE_AUDIO, Writer::new().bytes(1, &sound));
            }
            connection.send(kind::VOICE_AUDIO, Writer::new().bool(2, true));
        }
        self.set_phase(Phase::Thinking);
    }

    fn abort_run(&mut self) {
        if self.run_open {
            self.run_open = false;
            self.ignore_run = true;
            if let Some(connection) = self.subscriber() {
                connection.send(kind::VOICE_REQUEST, Writer::new());
            }
        }
    }

    fn go_idle(&mut self) {
        self.stop_sound();
        self.dictation = None;
        self.announcing = false;
        self.reply_started = false;
        self.continue_conversation = false;
        if let Some(listener) = &mut self.listener {
            listener.reset();
        }
        self.set_phase(Phase::Idle);
        self.update_microphone();
        if let Some(done) = self.interrupted.take() {
            self.ring(done);
        } else {
            self.timers.rang();
            if self.silent_soon {
                self.silence();
            }
        }
    }

    fn finish_speaking(&mut self) {
        if let Some(connection) = self.subscriber() {
            connection.send(kind::ANNOUNCE_FINISHED, Writer::new().bool(1, !self.playback_failed));
        }
        self.announcing = false;
        self.reply_started = false;
        if self.continue_conversation && !self.settings.microphone_muted {
            self.continue_conversation = false;
            self.set_phase(Phase::FollowUp(Instant::now() + FOLLOW_UP_DELAY));
        } else {
            self.go_idle();
        }
    }

    fn sound(&mut self, block: &Block) {
        if self.microphone.is_none() {
            return;
        }
        // A denied microphone delivers perfect silence instead of an error.
        if let Some(silent) = &mut self.silent_blocks {
            if block.iter().any(|sample| *sample != 0) {
                self.silent_blocks = None;
            } else {
                *silent += 1;
                if *silent == 300 {
                    log::warn!("The microphone is silent. Check that this app may use it.");
                    self.set_note("The microphone is silent. Check that Rosebush may use it.".into());
                }
            }
        }
        match self.phase {
            Phase::Listening => {
                self.outgoing.extend(block.iter().flat_map(|sample| sample.to_le_bytes()));
                if self.outgoing.len() >= 1024 {
                    let sound = std::mem::take(&mut self.outgoing);
                    if let Some(connection) = self.subscriber() {
                        connection.send(kind::VOICE_AUDIO, Writer::new().bytes(1, &sound));
                    }
                }
            }
            Phase::Dictating => {
                let heard = self.dictation.as_ref().is_some_and(|listener| listener.send(Dictated::Sound(*block)).is_ok());
                if !heard {
                    // The app has what it wants.
                    self.go_idle();
                }
            }
            // While a timer rings, someone may want to stop it.
            Phase::Idle | Phase::Ringing => {
                if let Some(listener) = &mut self.listener
                    && listener.hears(block)
                {
                    let phrase = listener.word.phrase;
                    listener.reset();
                    log::info!("Heard the wake word");
                    if self.phase == Phase::Ringing {
                        self.stop_sound();
                        self.interrupted = Some(self.reply.clone());
                    }
                    self.begin(phrase);
                }
            }
            _ => {}
        }
    }

    // Messages from Home Assistant

    fn subscriber(&self) -> Option<Connection> {
        let id = self.subscribers.last()?;
        self.connections.iter().find(|connection| connection.id == *id).cloned()
    }

    fn message(&mut self, connection: &Connection, number: u16, message: &Message) {
        match number {
            kind::HELLO_REQUEST => {
                let hello = Writer::new().uint(1, 1).uint(2, 10).string(3, "Rosebush").string(4, &self.settings.node_name());
                connection.send(kind::HELLO_RESPONSE, hello);
            }
            kind::DEVICE_INFO_REQUEST => connection.send(kind::DEVICE_INFO_RESPONSE, self.device_info()),
            kind::LIST_ENTITIES_REQUEST => {
                connection.send(kind::LIST_MEDIA_PLAYER, media_player());
                for (key, id, name) in TRACK_SENSORS {
                    connection.send(kind::LIST_TEXT_SENSOR, Writer::new().string(1, id).fixed32(2, key).string(3, name).string(5, "mdi:music"));
                }
                for entity in &self.entities {
                    let (kind, message) = entity_listing(entity);
                    connection.send(kind, message);
                }
                connection.send(kind::LIST_ENTITIES_DONE, Writer::new());
            }
            kind::SUBSCRIBE_STATES => {
                connection.send(kind::MEDIA_PLAYER_STATE, self.media_message());
                self.send_track(connection);
                self.entities.iter().for_each(|entity| send_entity_state(connection, entity));
            }
            kind::SWITCH_COMMAND | kind::NUMBER_COMMAND | kind::SELECT_COMMAND | kind::BUTTON_COMMAND => {
                let value = match number {
                    kind::SWITCH_COMMAND => json!(message.bool(2)),
                    kind::NUMBER_COMMAND => json!(tidy(message.float(2))),
                    kind::SELECT_COMMAND => json!(message.string(2)),
                    _ => Value::Null,
                };
                self.service.command_entity(message.uint(1) as u32, value);
            }
            kind::MEDIA_PLAYER_COMMAND => self.media_command(message),
            kind::SUBSCRIBE_VOICE => {
                self.subscribers.retain(|subscriber| *subscriber != connection.id);
                if message.bool(1) {
                    log::info!("Home Assistant uses this display as a voice satellite");
                    self.subscribers.push(connection.id);
                    self.note.clear();
                }
                self.update_microphone();
                self.show();
            }
            kind::VOICE_RESPONSE if message.bool(2) => {
                log::error!("Home Assistant could not start listening");
                self.run_open = false;
                self.go_idle();
                self.set_note("Home Assistant could not start listening.".into());
            }
            kind::VOICE_EVENT => {
                let data: Vec<_> = message.all(2).filter_map(Message::parse).map(|pair| (pair.string(1), pair.string(2))).collect();
                self.run_event(message.uint(1), &data);
            }
            kind::VOICE_TIMER if message.uint(1) == 3 => {
                let name = message.string(3);
                self.ring(if name.is_empty() { "Your timer is done".into() } else { format!("Your {name} timer is done") });
            }
            kind::ANNOUNCE_REQUEST => {
                let (sound, text, before) = (message.string(1), message.string(2), message.string(3));
                self.speak(&[before, sound], text);
                self.announcing = true;
                self.continue_conversation = message.bool(4);
                self.phrase = "";
                self.update_media();
            }
            kind::CONFIGURATION_REQUEST => connection.send(kind::CONFIGURATION_RESPONSE, self.configuration()),
            kind::SET_CONFIGURATION => {
                let wanted = message.all(1).find_map(|id| wake::find(&String::from_utf8_lossy(id)));
                let mut settings = self.settings.clone();
                settings.wake_word = wanted.map_or("", |word| word.id).into();
                self.change_settings(settings);
                self.save_settings();
            }
            _ => {}
        }
    }

    /// An event of the run that `listen` started. The numbers are ESPHome's `VoiceAssistantEvent`.
    fn run_event(&mut self, event: u64, data: &[(String, String)]) {
        let get = |name: &str| data.iter().find(|(key, _)| key == name).map(|(_, value)| value.trim().to_owned()).unwrap_or_default();
        const ERROR: u64 = 0;
        const RUN_START: u64 = 1;
        const RUN_END: u64 = 2;
        if self.ignore_run && event != RUN_START {
            if event == RUN_END {
                self.ignore_run = false;
            }
            return;
        }
        match event {
            RUN_START => self.ignore_run = false,
            // The end of speech.
            12 if self.phase == Phase::Listening => self.set_phase(Phase::Thinking),
            // The end of speech recognition.
            4 => {
                self.heard = get("text");
                // Before Home Assistant tries to make sense of it.
                if !self.answering && self.obey() {
                    return;
                }
                if self.phase == Phase::Listening { self.set_phase(Phase::Thinking) } else { self.show() }
            }
            // The end of understanding.
            6 => self.continue_conversation = get("continue_conversation") == "1",
            // The start and end of speech synthesis.
            7 => {
                self.reply = get("text");
                self.show();
            }
            8 if !self.reply_started => {
                let text = std::mem::take(&mut self.reply);
                self.speak(&[get("url")], text);
                self.reply_started = true;
            }
            ERROR => {
                let (code, message) = (get("code"), get("message"));
                log::warn!("Home Assistant could not answer: {code} {message}");
                // Another satellite heard the same wake word and answers instead.
                if code != "duplicate_wake_up_detected" {
                    self.set_note(if code == "stt-no-text-recognized" { "Sorry, I did not hear that.".into() } else { message });
                }
            }
            RUN_END => {
                self.run_open = false;
                if matches!(self.phase, Phase::Listening | Phase::Thinking) {
                    // There is no spoken reply.
                    self.finish_speaking();
                }
            }
            _ => {}
        }
    }

    // Voice commands

    /// Carries out what was just heard if it is a command for Rosebush or an app. Otherwise returns false, and Home Assistant answers.
    fn obey(&mut self) -> bool {
        let heard = self.heard.clone();
        // What Rosebush cannot do now may still be for an app.
        [false, true].into_iter().any(|apps_only| match self.service.find_command(&heard, self.phrase, apps_only) {
            Some(Found::Rosebush(command)) => self.service.read_command(&command).is_some_and(|order| self.carry_out(order)),
            Some(Found::App(message)) => {
                self.end_run();
                // Only now, because an app cannot speak during a conversation.
                self.service.tell_apps(message);
                true
            }
            None => false,
        })
    }

    fn end_run(&mut self) {
        self.abort_run();
        self.go_idle();
    }

    /// Returns false if there is nothing here that could do it. Then the conversation goes on.
    fn carry_out(&mut self, order: Order) -> bool {
        let answer = match order {
            Order::Open(screen) => {
                if !self.service.ask_display(&ScreenEvent::Open { screen }) {
                    return false;
                }
                None
            }
            Order::Playback(command) => {
                if !self.steer(command) {
                    return false;
                }
                None
            }
            Order::Volume(change) => {
                self.change_volume(change);
                None
            }
            Order::Alarm(intent, slots) => {
                let Some(app) = self.service.alarm_app() else {
                    log::info!("There is no app for alarms");
                    return false;
                };
                let command = Command { intent: intent.into(), text: self.heard.clone(), heard: self.heard.clone(), slots };
                self.end_run();
                // The app answers, because it knows whether that worked.
                self.service.tell_apps(AppMessage::Spoken(app, command));
                return true;
            }
            Order::SetTimer { length, name } => {
                let answer = format!("Timer set for {name}.");
                let done = format!("Your timer for {name} is done");
                self.timers.add(length, name, done);
                Some(answer)
            }
            Order::StopTimer => {
                if self.interrupted.take().is_some() {
                    None
                } else {
                    // One of Home Assistant's, perhaps.
                    let Some(next) = self.timers.stop_next() else { return false };
                    Some(format!("Stopped the timer for {}.", next.name))
                }
            }
            Order::SnoozeTimer => {
                let Some(done) = self.interrupted.take() else { return false };
                let name = format!("{} minutes", TIMER_SNOOZE.as_secs() / 60);
                let answer = format!("Snoozed for {name}.");
                self.timers.add(TIMER_SNOOZE, name, done);
                Some(answer)
            }
            Order::ShutUp => {
                let timer = self.interrupted.take().is_some();
                if self.service.alarm_rings() {
                    return self.carry_out(Order::Alarm("StopAlarm", Default::default()));
                }
                if timer {
                    None
                } else {
                    self.end_run();
                    self.silent_soon = true;
                    self.answer("Okay, I'll be quiet.".into());
                    return true;
                }
            }
        };
        self.end_run();
        if let Some(answer) = answer {
            self.answer(answer);
        }
        true
    }

    /// Says this with the voice of the assistant, as soon as Home Assistant has made the sound. Without one, the screen shows it.
    fn answer(&self, text: String) {
        let (events, service) = (self.events.clone(), self.service.clone());
        thread::spawn(move || {
            let _ = events.send(match service.speech(&text) {
                Ok(address) => Event::Say(address, text),
                Err(error) => Event::Unsaid(text, error),
            });
        });
    }

    fn device_info(&self) -> Writer {
        // Voice assistant, sound over this connection, timers, announcements and asking questions.
        const FEATURES: u64 = 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5;
        Writer::new()
            .string(2, &self.settings.node_name())
            .string(3, &self.settings.mac)
            .string(4, api::ESPHOME_VERSION)
            .string(6, "Smart display")
            .string(8, "rosebush.display")
            .string(9, env!("CARGO_PKG_VERSION"))
            .string(12, "Rosebush")
            .string(13, &self.settings.name)
            .uint(17, FEATURES)
            .bool(19, true)
    }

    fn configuration(&self) -> Writer {
        let mut message = Writer::new();
        for word in &WAKE_WORDS {
            message = message.message(1, Writer::new().string(1, word.id).string(2, word.phrase).string(3, "en"));
        }
        if let Some(word) = wake::find(&self.settings.wake_word) {
            message = message.string(2, word.id);
        }
        message.uint(3, 1)
    }

    // Sound

    fn speaker(&mut self) -> Result<&mut Speaker, String> {
        if self.speaker.is_none() {
            // macOS can lock up when a speaker opens while a microphone on the same device runs.
            let was_listening = self.microphone.take().is_some();
            let speaker = Speaker::open(&self.settings.speaker);
            if was_listening {
                self.open_microphone(false);
            }
            self.speaker = Some(speaker?);
            self.apply_volumes();
            self.duck();
        }
        Ok(self.speaker.as_mut().expect("the speaker was just opened"))
    }

    fn play_bundled(&mut self, sound: &[u8]) {
        self.stop_sound();
        if let Err(error) = self.speaker().and_then(|speaker| speaker.say(sound.to_vec())) {
            log::error!("{error}");
        }
    }

    fn stop_sound(&mut self) {
        self.playback += 1;
        self.downloading = 0;
        if let Some(speaker) = &self.speaker {
            speaker.stop_speaking();
        }
    }

    /// Plays these addresses one after another and shows the text meanwhile.
    fn speak(&mut self, addresses: &[String], text: String) {
        self.abort_run_for_announcement();
        self.stop_sound();
        self.playback_failed = false;
        self.reply = text;
        let addresses: Vec<_> = addresses.iter().filter(|address| !address.is_empty()).cloned().collect();
        self.downloading = addresses.len();
        let (events, playback, home_assistant) = (self.events.clone(), self.playback, self.home_assistant.clone());
        thread::spawn(move || {
            for address in addresses {
                let _ = events.send(Event::Downloaded(playback, download(&address, &home_assistant)));
            }
        });
        self.set_phase(Phase::Speaking);
    }

    fn abort_run_for_announcement(&mut self) {
        if self.phase == Phase::Listening {
            self.abort_run();
        }
    }

    fn ring(&mut self, done: String) {
        log::info!("A timer has finished");
        self.abort_run();
        self.stop_sound();
        self.heard.clear();
        self.reply = done;
        if let Some(listener) = &mut self.listener {
            listener.reset();
        }
        if let Err(error) = self.speaker().and_then(|speaker| speaker.say_repeatedly(TIMER_SOUND.to_vec(), RINGS)) {
            log::error!("{error}");
        }
        self.set_phase(Phase::Ringing);
    }

    /// The microphone is open only while something needs it.
    fn update_microphone(&mut self) {
        let dictating = self.phase == Phase::Dictating;
        let conversation = dictating || matches!(self.phase, Phase::Starting | Phase::Listening | Phase::Thinking | Phase::Speaking | Phase::FollowUp(_));
        let word = wake::find(&self.settings.wake_word).filter(|_| !self.subscribers.is_empty() && !self.settings.microphone_muted);
        if word.map(|word| word.id) != self.listener.as_ref().map(|listener| listener.word.id) {
            self.listener = word.and_then(|word| wake::Listener::new(word, &self.folder).map_err(|error| log::error!("{error}")).ok());
        }
        // An app needs no Home Assistant that uses this display as its satellite.
        let wanted = (!self.subscribers.is_empty() || dictating) && !self.settings.microphone_muted && (conversation || self.listener.is_some());
        if !wanted {
            if self.microphone.take().is_some() {
                log::info!("Microphone off");
            }
        } else if self.microphone.is_none() && self.microphone_retry.is_none() {
            // The speaker goes first, see `speaker`. If it fails, the next sound reports that.
            let _ = self.speaker();
            self.open_microphone(conversation);
            if self.microphone.is_some() {
                log::info!("Microphone on");
            }
        }
    }

    fn open_microphone(&mut self, conversation: bool) {
        match Microphone::open(&self.settings.microphone, self.events.clone()) {
            Ok(microphone) => {
                self.silent_blocks = Some(0);
                self.microphone_error.clear();
                self.microphone = Some(microphone);
            }
            Err(error) => {
                self.microphone_retry = Some(Instant::now() + MICROPHONE_RETRY);
                // Say it once, not on every retry.
                if self.microphone_error != error || conversation {
                    log::error!("{error}");
                    self.microphone_error.clone_from(&error);
                    self.set_note(error);
                }
            }
        }
    }

    // Media player

    fn media_command(&mut self, message: &Message) {
        if message.uint(1) != u64::from(MEDIA_PLAYER_KEY) {
            return;
        }
        if message.bool(6) {
            let address = message.string(7);
            if message.bool(8) && message.bool(9) {
                self.speak(&[address], String::new());
                self.announcing = true;
            } else {
                self.play_address(address);
            }
        }
        if message.bool(4) {
            self.end_silence();
            self.settings.media_volume = message.float(5).clamp(0., 1.);
            self.muted = false;
            self.apply_volumes();
            self.save_settings();
        }
        if message.bool(2) {
            match message.uint(3) {
                0 => {
                    self.end_silence();
                    self.control_music(PlaybackCommand::Play);
                }
                1 => self.control_music(PlaybackCommand::Pause),
                2 => self.control_music(PlaybackCommand::Stop),
                command @ (3 | 4) => {
                    if command == 4 {
                        self.end_silence();
                    }
                    self.muted = command == 3;
                    self.service.mute_player(self.muted);
                    self.apply_volumes();
                }
                _ => {}
            }
        }
        self.media_state = MediaState::Idle;
        self.update_media();
        // Answer even if nothing changed, or Home Assistant keeps its own guess.
        self.broadcast_media();
    }

    fn play_address(&mut self, address: String) {
        self.music_playback += 1;
        let file = address.split(['?', '#']).next().and_then(|path| path.rsplit('/').next()).unwrap_or_default();
        self.media_title = if file.is_empty() { "Home Assistant".into() } else { file.into() };
        let (events, playback, home_assistant) = (self.events.clone(), self.music_playback, self.home_assistant.clone());
        thread::spawn(move || events.send(Event::MusicDownloaded(playback, download(&address, &home_assistant))));
    }

    fn play_app_sound(&mut self, sound: AppSound) {
        self.end_app_sound();
        // Whatever is still downloading comes too late.
        self.music_playback += 1;
        match self.speaker().and_then(|speaker| speaker.play_music(sound.data, sound.repeat)) {
            Ok(length) => {
                self.app_sound = Some(sound.number);
                self.media_title = sound.title;
                self.media_playing = true;
                self.app_length = length.unwrap_or_default().as_secs_f64();
                let sounding = Sounding { playing: true, position: 0., length: self.app_length };
                self.service.follow_app_sound(sound.number, Some(sounding));
            }
            Err(error) => {
                log::error!("{error}");
                self.service.follow_app_sound(sound.number, None);
            }
        }
        self.update_media();
    }

    /// Tells the app that its sound is over, if there is one.
    fn end_app_sound(&mut self) {
        if let Some(number) = self.app_sound.take() {
            self.service.follow_app_sound(number, None);
        }
    }

    fn dictate(&mut self, listener: Sender<Dictated>) {
        self.heard.clear();
        self.reply.clear();
        self.note.clear();
        self.dictation = Some(listener);
        self.microphone_retry = None;
        self.set_phase(Phase::Dictating);
        self.update_microphone();
        if self.microphone.is_none() {
            self.go_idle();
        }
    }

    fn change_entities(&mut self, entities: Vec<AppEntity>) {
        // A new state alone needs no new list.
        let without_states = |entities: &[AppEntity]| -> Vec<AppEntity> {
            entities.iter().cloned().map(|mut known| { known.entity.state = Value::Null; known }).collect()
        };
        let same = without_states(&self.entities) == without_states(&entities);
        self.entities = entities;
        if !self.connections.is_empty() {
            if same {
                for connection in &self.connections {
                    self.entities.iter().for_each(|entity| send_entity_state(connection, entity));
                }
            } else {
                // Several apps may start at once.
                self.relist = Some(Instant::now() + RELIST_DELAY);
            }
        }
    }

    /// What Home Assistant itself plays here comes first, then Sendspin.
    fn control_music(&mut self, command: PlaybackCommand) {
        if !self.media_playing && self.sendspin.has_track() {
            self.service.control_playback(command);
        }
        match (command, &self.speaker) {
            (PlaybackCommand::Play, Some(speaker)) => speaker.music().play(),
            (PlaybackCommand::Pause, Some(speaker)) => speaker.music().pause(),
            (PlaybackCommand::Stop, _) => {
                self.music_playback += 1;
                if let Some(speaker) = &self.speaker {
                    speaker.music().stop();
                }
            }
            _ => {}
        }
        if let (Some(number), Some(speaker), PlaybackCommand::Play | PlaybackCommand::Pause) = (self.app_sound, &self.speaker, command) {
            let sounding = Sounding { playing: !speaker.music().is_paused(), position: speaker.music().get_pos().as_secs_f64(), length: self.app_length };
            self.service.follow_app_sound(number, Some(sounding));
        }
    }

    /// Controls whatever plays, here or in Home Assistant. Returns false if somebody else has to answer.
    fn steer(&mut self, command: PlaybackCommand) -> bool {
        // A sound that Home Assistant or an app plays here has no tracks.
        if self.media_playing {
            if !matches!(command, PlaybackCommand::Play | PlaybackCommand::Pause) {
                return false;
            }
            self.control_music(command);
        } else if self.sendspin.playing || !self.service.ask_display(&ScreenEvent::Control { command }) {
            if !self.sendspin.has_track() {
                return false;
            }
            match self.sendspin.accepted(command) {
                Some(command) => self.service.control_playback(command),
                None => self.set_note("The player cannot do that.".into()),
            }
        }
        if command == PlaybackCommand::Play {
            self.end_silence();
        }
        true
    }

    fn change_volume(&mut self, change: VolumeChange) {
        self.end_silence();
        // Only the display knows whether another player is what someone hears.
        if self.media_playing || !self.service.ask_display(&ScreenEvent::ChangeVolume { change }) {
            self.settings.media_volume = share(change.apply(percent(self.settings.media_volume)));
            self.apply_volumes();
            self.save_settings();
            self.broadcast_media();
        }
    }

    /// Mutes everything but alarms and timers.
    fn silence(&mut self) {
        log::info!("Silent until someone changes the volume or plays something");
        (self.silent_soon, self.silent, self.muted) = (false, true, true);
        self.service.mute_player(true);
        self.apply_volumes();
        self.broadcast_media();
    }

    fn end_silence(&mut self) {
        self.silent_soon = false;
        if std::mem::take(&mut self.silent) {
            self.muted = false;
            self.service.mute_player(false);
            self.apply_volumes();
            self.broadcast_media();
        }
    }

    fn apply_volumes(&mut self) {
        let music = if self.muted { 0. } else { self.settings.media_volume };
        let voice = if self.silent && self.phase != Phase::Ringing { 0. } else { self.settings.volume };
        if let Some(speaker) = &mut self.speaker {
            speaker.set_volumes(voice, music);
        }
    }

    fn update_media(&mut self) {
        let paused = self.speaker.as_ref().is_some_and(|speaker| speaker.music().is_paused());
        self.service.show_own_music(self.media_playing.then(|| OwnMusic { title: self.media_title.clone(), playing: !paused }));
        let state = match self.phase {
            Phase::Speaking if self.announcing => MediaState::Announcing,
            _ if self.media_playing && paused => MediaState::Paused,
            _ if self.media_playing || self.sendspin.playing => MediaState::Playing,
            _ if self.sendspin.has_track() => MediaState::Paused,
            _ => MediaState::Idle,
        };
        if state != self.media_state {
            self.media_state = state;
            self.broadcast_media();
        }
    }

    fn show_playback(&mut self, playback: PlaybackState) {
        let old = std::mem::replace(&mut self.sendspin, playback);
        // An app's own sound is what plays then.
        if self.sendspin.playing && !old.playing && self.media_playing && self.app_sound.is_none() {
            // The newest music wins.
            if let Some(speaker) = &self.speaker {
                speaker.music().stop();
            }
            self.media_playing = false;
        }
        let track = |state: &PlaybackState| [state.title.clone(), state.artist.clone(), state.album.clone()];
        if track(&old) != track(&self.sendspin) {
            for connection in &self.connections {
                self.send_track(connection);
            }
        }
        if old.muted != self.sendspin.muted {
            // A player that comes or goes does not mean that someone wants to hear it.
            if !self.sendspin.muted && old.server == self.sendspin.server {
                self.silent = false;
            }
            self.muted = self.sendspin.muted || self.silent;
            self.apply_volumes();
            self.broadcast_media();
        }
        self.update_media();
    }

    fn send_track(&self, connection: &Connection) {
        let texts = [&self.sendspin.title, &self.sendspin.artist, &self.sendspin.album];
        for ((key, ..), text) in TRACK_SENSORS.iter().zip(texts) {
            connection.send(kind::TEXT_SENSOR_STATE, Writer::new().fixed32(1, *key).string(2, text));
        }
    }

    fn broadcast_media(&self) {
        for connection in &self.connections {
            connection.send(kind::MEDIA_PLAYER_STATE, self.media_message());
        }
    }

    fn media_message(&self) -> Writer {
        Writer::new().fixed32(1, MEDIA_PLAYER_KEY).uint(2, self.media_state as u64).float(3, self.settings.media_volume).bool(4, self.muted || self.sendspin.playing && self.sendspin.muted)
    }

    // Settings and screen

    fn change_settings(&mut self, settings: VoiceSettings) {
        let old = std::mem::replace(&mut self.settings, settings);
        if old.speaker != self.settings.speaker {
            self.speaker = None;
            // Reopens after the speaker, see `speaker`.
            self.microphone = None;
        }
        if old.microphone != self.settings.microphone {
            self.microphone = None;
        }
        self.microphone_retry = None;
        self.apply_volumes();
        if self.settings.microphone_muted && !matches!(self.phase, Phase::Idle | Phase::Ringing | Phase::Speaking) {
            self.abort_run();
            self.go_idle();
        }
        self.update_microphone();
        self.note.clear();
        self.show();
    }

    fn save_settings(&self) {
        self.service.keep_voice(self.settings.wake_word.clone(), self.settings.media_volume);
    }

    fn set_note(&mut self, note: String) {
        self.note = note;
        self.note_since = Instant::now();
        self.show();
    }

    fn show(&self) {
        let phase = match self.phase {
            Phase::Idle => VoicePhase::Idle,
            Phase::Starting | Phase::Listening | Phase::FollowUp(_) => VoicePhase::Listening,
            Phase::Dictating => VoicePhase::Dictating,
            Phase::Thinking => VoicePhase::Thinking,
            Phase::Speaking => VoicePhase::Speaking,
            Phase::Ringing => VoicePhase::Ringing,
        };
        self.service.show_voice(VoiceState { phase, heard: self.heard.clone(), reply: self.reply.clone(), note: self.note.clone(), connected: !self.subscribers.is_empty() });
    }
}

/// Without the noise of a float's last digits.
fn tidy(value: f32) -> f64 {
    (f64::from(value) * 1e4).round() / 1e4
}

/// How the entity is listed for Home Assistant.
fn entity_listing(known: &AppEntity) -> (u16, Writer) {
    let entity = &known.entity;
    let base = Writer::new().string(1, &format!("{}_{}", known.app.replace(['.', '-'], "_"), entity.id)).fixed32(2, known.key).string(3, &known.name);
    let (icon, unit, class) = (entity.icon.as_str(), entity.unit.as_str(), entity.class.as_str());
    match entity.kind {
        EntityKind::BinarySensor => (kind::LIST_BINARY_SENSOR, base.string(5, class).string(8, icon)),
        // 1 makes it a measurement, which gets a history chart.
        EntityKind::Sensor => (kind::LIST_SENSOR, base.string(5, icon).string(6, unit).uint(7, entity.decimals.into()).string(9, class).uint(10, 1)),
        EntityKind::TextSensor => (kind::LIST_TEXT_SENSOR, base.string(5, icon).string(8, class)),
        EntityKind::Switch => (kind::LIST_SWITCH, base.string(5, icon).string(9, class)),
        EntityKind::Number => (kind::LIST_NUMBER, base.string(5, icon).float(6, entity.min).float(7, entity.max).float(8, entity.step).string(11, unit).string(13, class)),
        EntityKind::Select => (kind::LIST_SELECT, entity.options.iter().fold(base.string(5, icon), |message, option| message.string(6, option))),
        EntityKind::Button => (kind::LIST_BUTTON, base.string(5, icon).string(8, class)),
    }
}

fn send_entity_state(connection: &Connection, known: &AppEntity) {
    let state = &known.entity.state;
    let base = Writer::new().fixed32(1, known.key);
    // Null means unknown.
    let missing = state.is_null();
    let number = state.as_f64().unwrap_or_default() as f32;
    let text = state.as_str().unwrap_or_default();
    let on = state.as_bool().unwrap_or_default();
    let (kind, message) = match known.entity.kind {
        EntityKind::BinarySensor => (kind::BINARY_SENSOR_STATE, base.bool(2, on).bool(3, missing)),
        EntityKind::Sensor => (kind::SENSOR_STATE, base.float(2, number).bool(3, missing)),
        EntityKind::TextSensor => (kind::TEXT_SENSOR_STATE, base.string(2, text).bool(3, missing)),
        EntityKind::Switch => (kind::SWITCH_STATE, base.bool(2, on).bool(4, missing)),
        EntityKind::Number => (kind::NUMBER_STATE, base.float(2, number).bool(3, missing)),
        EntityKind::Select => (kind::SELECT_STATE, base.string(2, text).bool(3, missing)),
        EntityKind::Button => return,
    };
    connection.send(kind, message);
}

fn media_player() -> Writer {
    // Pause, set volume, mute, play media, stop, play and announce.
    const FEATURES: u64 = 1 | 1 << 2 | 1 << 3 | 1 << 9 | 1 << 12 | 1 << 14 | 1 << 20;
    // Home Assistant converts replies and announcements to these formats.
    let format = |purpose| Writer::new().string(1, "flac").uint(2, 48_000).uint(3, 1).uint(4, purpose).uint(5, 2);
    Writer::new()
        .string(1, "media_player")
        .fixed32(2, MEDIA_PLAYER_KEY)
        .string(3, "Media player")
        .bool(8, true)
        .message(9, format(0))
        .message(9, format(1))
        .uint(11, FEATURES)
}

/// Where to try to fetch a sound, best first. Home Assistant may name an address that only it can
/// reach, for example inside a container, so its own sounds come from the address that works here.
fn sources(address: &str, home_assistant: &str) -> Vec<String> {
    let path = reqwest::Url::parse(address).ok().map(|url| match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    });
    let own = path.filter(|path| !home_assistant.is_empty() && ["/api/", "/local/", "/media/"].iter().any(|start| path.starts_with(start)));
    let mut sources: Vec<_> = own.map(|path| format!("{home_assistant}{path}")).into_iter().collect();
    if sources.first().is_none_or(|source| source != address) {
        sources.push(address.to_owned());
    }
    sources
}

fn download(address: &str, home_assistant: &str) -> Result<Vec<u8>, String> {
    let mut result = Err(String::new());
    for source in sources(address, home_assistant) {
        result = fetch(&source);
        if result.is_ok() {
            break;
        }
    }
    result
}

pub fn fetch(address: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    if !(address.starts_with("http://") || address.starts_with("https://")) {
        return Err("Home Assistant sent an address that cannot be played".into());
    }
    let client = reqwest::blocking::Client::builder().connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(120)).build();
    let response = client.and_then(|client| client.get(address).send()).and_then(reqwest::blocking::Response::error_for_status);
    let response = response.map_err(|error| format!("Could not fetch the sound: {}", rosebush_protocol::describe(error)))?;
    let mut sound = Vec::new();
    response.take(MAX_SOUND_BYTES + 1).read_to_end(&mut sound).map_err(|error| format!("Could not fetch the sound: {error}"))?;
    if sound.len() as u64 > MAX_SOUND_BYTES {
        return Err("This sound is too long to play".into());
    }
    Ok(sound)
}

#[cfg(test)]
mod tests {
    use super::sources;

    #[test]
    fn home_assistant_sounds_come_from_the_address_that_works_here() {
        let home = "http://10.0.0.2:8123";
        assert_eq!(sources("http://172.30.0.5:8123/api/tts_proxy/a.flac?sig=1", home), ["http://10.0.0.2:8123/api/tts_proxy/a.flac?sig=1", "http://172.30.0.5:8123/api/tts_proxy/a.flac?sig=1"]);
        assert_eq!(sources("http://10.0.0.2:8123/api/a.flac", home), ["http://10.0.0.2:8123/api/a.flac"]);
        assert_eq!(sources("https://radio.example/stream.mp3", home), ["https://radio.example/stream.mp3"]);
        assert_eq!(sources("http://172.30.0.5:8123/api/a.flac", ""), ["http://172.30.0.5:8123/api/a.flac"]);
    }
}
