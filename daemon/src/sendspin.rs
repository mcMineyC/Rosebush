//! A Sendspin player: servers such as Music Assistant find this display, connect to it and play in
//! sync with other rooms. Follows https://github.com/Sendspin/spec with the roles player, metadata,
//! color, artwork, and controller for the buttons on the display.
use crate::Service;
use crate::artwork::{Artwork, Assembler};
use crate::service::percent;
use crate::settings::Settings;
use crate::voice::{DUCKED, output_device};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use rosebush_protocol::{Colours, PlaybackCommand, PlaybackState, Repeat};
use sendspin::audio::decode::{Decoder, StreamDecoder};
use sendspin::audio::{AppliedControls, AudioBuffer, AudioFormat, AudioWork, CommitRejected, ControlUpdate, OutputError, PlayerEvent, PlayerSession, SyncedPlayer, SyncedPlayerConfig};
use sendspin::protocol::messages::{
    ArtworkChannel, ArtworkSource, ArtworkV1Support, AudioFormatSpec, ColorState, ControllerState, GoodbyeReason, GroupUpdate, ImageFormat, Message, MetadataState, PlaybackState as GroupState, PlayerState, PlayerStateCommand, PlayerV1Support, RepeatMode, ServerActivate, ServerState, StreamPlayerConfig,
};
use sendspin::roles::{ArtworkEvent, ArtworkOutput};
use sendspin::sync::ClockSync;
use sendspin::{ConnectionManager, Controller, FileStore, ManagedConnection, ProtocolClientBuilder};
use serde::{Deserialize, Serialize};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const PATH: &str = "/sendspin";
const RATE: u32 = 48_000;
/// Encoded sound that may wait here. Decoded it takes a few times as much memory.
const BUFFER_BYTES: u32 = 4 * 1024 * 1024;
/// Of the covers, in pixels. Every server can send this size, and the screen shows them a little smaller.
const COVER: u32 = 512;
const LEAD: Duration = Duration::from_millis(500);
const SPEAKER_RETRY: Duration = Duration::from_secs(5);
/// Until the clocks agree, look often whether they do.
const CLOCK_RETRY: Duration = Duration::from_millis(100);
/// The estimate of the server's clock improves while an update waits, so look at it again.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
const STOP_LIMIT: Duration = Duration::from_secs(8);
/// Music goes down quickly and comes back slowly.
const DUCK_SECONDS: f32 = 0.15;
const UNDUCK_SECONDS: f32 = 0.6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendspinSettings {
    pub enabled: bool,
    pub port: u16,
    /// Lets servers find this display by themselves.
    pub discoverable: bool,
    /// How much later than the sound output the speaker is heard, in milliseconds.
    pub delay: u16,
    /// The server that played last. It wins when several want this display and none plays.
    pub last_server: String,
}

impl Default for SendspinSettings {
    fn default() -> Self {
        Self { enabled: true, port: 8928, discoverable: true, delay: 0, last_server: String::new() }
    }
}

pub enum Command {
    Playback(PlaybackCommand),
    /// In percent.
    Volume(u8),
    Mute(bool),
    /// In milliseconds.
    Delay(u16),
    /// Part of the device's name; empty for the default.
    Speaker(String),
    Stop,
}

/// The running player. Dropping this says goodbye to the server and closes the speaker.
pub struct Sendspin {
    commands: UnboundedSender<Command>,
    thread: JoinHandle<()>,
}

impl Drop for Sendspin {
    fn drop(&mut self) {
        self.tell(Command::Stop);
        let patience = Instant::now() + STOP_LIMIT;
        while !self.thread.is_finished() {
            if Instant::now() > patience {
                return log::error!("The Sendspin player did not stop in time");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Sendspin {
    pub fn start(service: Arc<Service>, settings: &Settings, folder: &Path, ducked: Arc<AtomicBool>) -> Result<Self, String> {
        let (port, voice) = (settings.sendspin.port, &settings.voice);
        let controls = AppliedControls { volume: percent(voice.media_volume), muted: false, output_delay_ms: settings.sendspin.delay };
        let format = |codec: &str| AudioFormatSpec { codec: codec.into(), channels: 2, sample_rate: RATE, bit_depth: 16 };
        let builder = ProtocolClientBuilder::builder()
            .persistence(Arc::new(FileStore::new(folder.join("sendspin"))))
            // The library cannot pair yet, and without pairing this is the only way to play.
            .unpaired_access(true)
            .name(voice.name.clone())
            .product_name(Some("Smart display".into()))
            .manufacturer(Some("Rosebush".into()))
            .software_version(Some(env!("CARGO_PKG_VERSION").into()))
            .mac_address(Some(voice.mac.to_lowercase()))
            .player_v1_support(PlayerV1Support {
                // One sample rate only, because the speaker would have to reopen for another.
                supported_formats: vec![format("flac"), format("pcm")],
                buffer_capacity: BUFFER_BYTES,
                // They are part of the state now.
                supported_commands: Vec::new(),
            })
            .initial_player_state(PlayerState {
                volume: Some(controls.volume),
                muted: Some(controls.muted),
                output_delay_ms: controls.output_delay_ms,
                required_lead_time_ms: LEAD.as_millis() as u32,
                min_buffer_ms: LEAD.as_millis() as u32,
                supported_commands: vec![PlayerStateCommand::Volume, PlayerStateCommand::Mute, PlayerStateCommand::SetOutputDelay],
                format: None,
            })
            .artwork_v1_support(ArtworkV1Support {
                channels: vec![ArtworkChannel { source: ArtworkSource::Album, format: ImageFormat::Jpeg, media_width: COVER, media_height: COVER }],
            })
            .metadata()
            .color()
            .controller()
            .build();

        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("sendspin").enable_all().build().map_err(|error| error.to_string())?;
        let listener = runtime.block_on(builder.listen(("0.0.0.0", port))).map_err(|error| format!("Could not listen for Sendspin on port {port}: {error}"))?.path(PATH);
        let discovery = if settings.sendspin.discoverable {
            announce(settings).map_err(|error| log::warn!("Sendspin servers will not find this display by themselves: {error}")).ok()
        } else {
            None
        };
        log::info!("Sendspin player {} is ready on port {port}", voice.name);

        let (commands, received) = unbounded_channel();
        let last_server = Some(settings.sendspin.last_server.clone()).filter(|server| !server.is_empty());
        let player = Player { service, commands: received, ducked, speaker: voice.speaker.clone(), controls };
        let thread = thread::spawn(move || {
            run(&runtime, listener, last_server, player);
            if let Some(discovery) = discovery {
                let _ = discovery.shutdown();
            }
            runtime.shutdown_timeout(Duration::from_secs(1));
        });
        Ok(Self { commands, thread })
    }

    pub fn tell(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

fn announce(settings: &Settings) -> Result<ServiceDaemon, mdns_sd::Error> {
    let node = settings.voice.node_name();
    // The voice satellite announces a host of its own, so this one has another name.
    let host = format!("{node}-music.local.");
    let service = ServiceInfo::new("_sendspin._tcp.local.", &node, &host, "", settings.sendspin.port, &[("path", PATH), ("name", &settings.voice.name)][..])?.enable_addr_auto();
    let daemon = ServiceDaemon::new()?;
    daemon.register(service)?;
    Ok(daemon)
}

fn run(runtime: &Runtime, listener: sendspin::ProtocolListener, last_server: Option<String>, mut player: Player) {
    runtime.block_on(async {
        let mut manager = ConnectionManager::new(listener);
        manager.set_last_played(last_server);
        loop {
            tokio::select! {
                connection = manager.next_connection() => {
                    let Some(connection) = connection else { break };
                    let name = connection.server_hello.name.clone();
                    log::info!("Sendspin server {name} connected");
                    let end = player.serve(connection, &manager).await;
                    player.service.show_playback(PlaybackState::default());
                    player.service.show_cover(&[]);
                    log::info!("Sendspin server {name} disconnected");
                    if end.is_break() {
                        break;
                    }
                }
                command = player.commands.recv() => if player.remember(command).is_break() { break },
            }
        }
        if let Err(error) = manager.disconnect(GoodbyeReason::UserRequest).await {
            log::debug!("Sendspin: {error}");
        }
    });
}

/// What outlasts a connection.
struct Player {
    service: Arc<Service>,
    commands: UnboundedReceiver<Command>,
    ducked: Arc<AtomicBool>,
    speaker: String,
    controls: AppliedControls,
}

impl Player {
    /// Takes in a command that needs no server. Breaks when it is time to stop.
    fn remember(&mut self, command: Option<Command>) -> ControlFlow<()> {
        match command {
            None | Some(Command::Stop) => return ControlFlow::Break(()),
            Some(Command::Volume(volume)) => self.controls.volume = volume,
            Some(Command::Mute(muted)) => self.controls.muted = muted,
            Some(Command::Delay(delay)) => self.controls.output_delay_ms = delay,
            Some(Command::Speaker(speaker)) => self.speaker = speaker,
            Some(Command::Playback(_)) => {}
        }
        ControlFlow::Continue(())
    }

    fn requested_controls(&self) -> ControlUpdate {
        ControlUpdate { volume: Some(self.controls.volume), muted: Some(self.controls.muted), output_delay_ms: Some(self.controls.output_delay_ms) }
    }

    /// Plays for one server until it leaves, another one takes over, or this player stops (`Break`).
    async fn serve(&mut self, connection: ManagedConnection, manager: &ConnectionManager) -> ControlFlow<()> {
        let ManagedConnection { mut messages, player, artwork, visualizer, clock_sync, sender: _sender, controller, server_id, server_hello, .. } = connection;
        drop(visualizer);
        let mut artwork = artwork.attach(NoOutput);
        let mut session: PlayerSession = player.attach_empty();
        let mut applied = session.controls();
        // They may have changed since the start, which is what a new connection begins with.
        if let Err(error) = session.update_controls(self.requested_controls()) {
            log::warn!("Sendspin: {error}");
        }
        let mut track = Track::new(server_hello.name, clock_sync.clone());
        let mut output = Output { clock: clock_sync, format: None, decoder: None, player: None, retry: None };
        self.service.show_playback(track.state(self.controls.muted));
        loop {
            let wait = track.wait();
            tokio::select! {
                event = session.recv() => match event {
                    Some(event) => output.handle(event, &mut session, self),
                    None => break,
                },
                message = messages.recv() => match message {
                    Some(message) => {
                        track.handle(message);
                        if track.playing {
                            manager.set_last_played(Some(server_id.clone()));
                            self.service.keep_last_server(&server_id);
                        }
                    }
                    None => break,
                },
                Some(event) = artwork.recv() => track.handle_artwork(event),
                Ok(()) = applied.changed() => {
                    self.controls = applied.borrow_and_update().clone();
                    self.service.keep_player(self.controls.volume, self.controls.output_delay_ms);
                    track.changed = true;
                }
                command = self.commands.recv() => match command {
                    Some(Command::Playback(command)) => control(&controller, command, track.seek_limit()),
                    command => {
                        let speaker = self.speaker.clone();
                        if self.remember(command).is_break() {
                            session.shutdown().await;
                            return ControlFlow::Break(());
                        }
                        if speaker != self.speaker {
                            output.open(&mut session, self);
                        }
                        if let Err(error) = session.update_controls(self.requested_controls()) {
                            log::warn!("Sendspin: {error}");
                        }
                        continue;
                    }
                },
                () = tokio::time::sleep(wait) => {}
            }
            if track.advance() {
                self.service.show_playback(track.state(self.controls.muted));
                self.service.show_cover(track.cover());
            }
        }
        session.shutdown().await;
        ControlFlow::Continue(())
    }
}

/// The library can hand finished covers to an output. They go to the displays instead.
struct NoOutput;

impl ArtworkOutput for NoOutput {
    type Prepared = ();

    fn commit(&self, _: u8, (): ()) -> Result<(), OutputError> {
        Ok(())
    }

    fn end(&self) -> Result<(), OutputError> {
        Ok(())
    }
}

/// Sends a command without holding up the sound.
fn control(controller: &Controller, command: PlaybackCommand, seek_limit: Option<u64>) {
    let controller = controller.clone();
    tokio::spawn(async move {
        let result = match command {
            PlaybackCommand::Play => controller.play().await,
            PlaybackCommand::Pause => controller.pause().await,
            PlaybackCommand::Stop => controller.stop().await,
            PlaybackCommand::Next => controller.next().await,
            PlaybackCommand::Previous => controller.previous().await,
            PlaybackCommand::Seek(seconds) => controller.seek(((f64::from(seconds.max(0.)) * 1000.) as u64).min(seek_limit.unwrap_or(u64::MAX))).await,
            PlaybackCommand::Repeat(Repeat::Off) => controller.repeat(RepeatMode::Off).await,
            PlaybackCommand::Repeat(Repeat::One) => controller.repeat(RepeatMode::One).await,
            PlaybackCommand::Repeat(Repeat::All) => controller.repeat(RepeatMode::All).await,
            PlaybackCommand::Shuffle(shuffle) => controller.shuffle(shuffle).await,
        };
        if let Err(error) = result {
            log::warn!("The Sendspin server did not get {command:?}: {error}");
        }
    });
}

/// The speaker and what decodes for it. The speaker is open only while a stream runs.
struct Output {
    clock: Arc<parking_lot::Mutex<ClockSync>>,
    /// Of the running stream.
    format: Option<AudioFormat>,
    /// With the stream settings it is for.
    decoder: Option<(StreamPlayerConfig, StreamDecoder)>,
    player: Option<SyncedPlayer>,
    /// When to try the speaker again.
    retry: Option<Instant>,
}

impl Output {
    fn handle(&mut self, event: PlayerEvent, session: &mut PlayerSession, settings: &Player) {
        match event {
            PlayerEvent::Start(config) => {
                // Sound of the stream before may still arrive, so the decoder changes only with the sound.
                let decoder = StreamDecoder::new(&config).map_err(|error| log::error!("Could not play this Sendspin stream: {error}"));
                self.format = decoder.ok().map(|decoder| decoder.format().clone());
                let same = match (&self.format, &self.player) {
                    (Some(format), Some(player)) => (format.sample_rate, format.channels) == (player.format().sample_rate, player.format().channels),
                    _ => false,
                };
                if !same {
                    self.open(session, settings);
                }
            }
            PlayerEvent::Audio(work) => {
                if self.player.is_none() && self.retry.is_some_and(|at| Instant::now() >= at) {
                    self.open(session, settings);
                }
                if self.player.is_some() {
                    self.play(work);
                }
            }
            // The library has emptied the speaker's queue already.
            PlayerEvent::Clear => {}
            PlayerEvent::End => {
                (self.format, self.decoder) = (None, None);
                self.close(session);
            }
            PlayerEvent::OutputLost(error) => {
                log::error!("The speaker stopped: {error}");
                self.player = None;
                self.retry = Some(Instant::now() + SPEAKER_RETRY);
            }
        }
    }

    fn play(&mut self, work: AudioWork) {
        let Some(config) = work.format() else { return };
        if self.decoder.as_ref().is_none_or(|(current, _)| current != config) {
            self.decoder = StreamDecoder::new(config).ok().map(|decoder| (config.clone(), decoder));
        }
        let Some((_, decoder)) = &self.decoder else { return };
        let samples = match decoder.decode(work.data()) {
            Ok(samples) => samples,
            Err(error) => return log::warn!("Could not decode sound from the Sendspin server: {error}"),
        };
        let buffer = AudioBuffer { timestamp: work.timestamp(), samples, format: decoder.format().clone() };
        // A broken speaker also arrives as `OutputLost`.
        if let Err(CommitRejected::Output(error)) = work.commit(buffer) {
            log::debug!("The speaker refused sound: {error}");
        }
    }

    fn close(&mut self, session: &mut PlayerSession) {
        self.retry = None;
        if let Err(error) = session.release_output() {
            log::debug!("Sendspin: {error}");
        }
        self.player = None;
    }

    /// Opens the speaker for the running stream, if there is one.
    fn open(&mut self, session: &mut PlayerSession, settings: &Player) {
        self.close(session);
        let Some(format) = self.format.clone() else { return };
        let mut duck = Duck::new(settings.ducked.clone(), format.sample_rate, format.channels.into());
        let opened = settings.service.open_speaker(|| {
            let config = SyncedPlayerConfig { device: Some(output_device(&settings.speaker)?), volume: settings.controls.volume, muted: settings.controls.muted, buffer_size: None };
            SyncedPlayer::with_process_callback(format, self.clock.clone(), config, Box::new(move |samples| duck.apply(samples))).map_err(|error| error.to_string())
        });
        let installed = opened.and_then(|player| {
            session.begin_output_install().and_then(|permit| permit.install(player.control())).map_err(|error| error.to_string())?;
            Ok(player)
        });
        match installed {
            Ok(player) => self.player = Some(player),
            Err(error) => {
                log::error!("Could not open the speaker for Sendspin: {error}");
                self.retry = Some(Instant::now() + SPEAKER_RETRY);
            }
        }
    }
}

/// Lowers the music while someone talks with the assistant. Runs in the sound driver's thread,
/// after the buffers, so it works at once.
struct Duck {
    ducked: Arc<AtomicBool>,
    channels: usize,
    gain: f32,
    down: f32,
    up: f32,
}

impl Duck {
    fn new(ducked: Arc<AtomicBool>, rate: u32, channels: usize) -> Self {
        let gain = if ducked.load(Ordering::Relaxed) { DUCKED } else { 1. };
        let step = |seconds: f32| (1. - DUCKED) / (rate as f32 * seconds);
        Self { ducked, channels: channels.max(1), gain, down: step(DUCK_SECONDS), up: step(UNDUCK_SECONDS) }
    }

    fn apply(&mut self, samples: &mut [f32]) {
        let ducked = self.ducked.load(Ordering::Relaxed);
        if !ducked && self.gain == 1. {
            return;
        }
        for frame in samples.chunks_mut(self.channels) {
            self.gain = if ducked { (self.gain - self.down).max(DUCKED) } else { (self.gain + self.up).min(1.) };
            for sample in frame {
                *sample *= self.gain;
            }
        }
    }
}

/// State that the server may send ahead of time: the current one, and at most one that waits.
struct Scheduled<T> {
    current: Option<T>,
    waiting: Option<(i64, T)>,
}

impl<T> Default for Scheduled<T> {
    fn default() -> Self {
        Self { current: None, waiting: None }
    }
}

impl<T> Scheduled<T> {
    /// `now` is the server's time, if known. The first state applies at once.
    fn receive(&mut self, state: T, at: i64, now: Option<i64>) {
        if self.current.is_some() && now.is_some_and(|now| at > now) {
            self.waiting = Some((at, state));
        } else {
            *self = Self { current: Some(state), waiting: None };
        }
    }

    /// Applies what has waited long enough, and returns whether it did.
    fn advance(&mut self, now: Option<i64>) -> bool {
        let due = self.waiting.take_if(|(at, _)| now.is_none_or(|now| *at <= now));
        let changed = due.is_some();
        if let Some((_, state)) = due {
            self.current = Some(state);
        }
        changed
    }
}

/// What the server says about the music.
struct Track {
    server: String,
    clock: Arc<parking_lot::Mutex<ClockSync>>,
    playing: bool,
    metadata: Scheduled<MetadataState>,
    colours: Scheduled<ColorState>,
    cover: Scheduled<Vec<u8>>,
    assembler: Assembler,
    controller: Option<ControllerState>,
    changed: bool,
    /// The position was worked out without knowing the server's clock.
    guessed: bool,
}

impl Track {
    fn new(server: String, clock: Arc<parking_lot::Mutex<ClockSync>>) -> Self {
        Self { server, clock, playing: false, metadata: Scheduled::default(), colours: Scheduled::default(), cover: Scheduled::default(), assembler: Assembler::default(), controller: None, changed: true, guessed: false }
    }

    /// The server's time in microseconds, once the clocks agree.
    fn now(&self) -> Option<i64> {
        let clock = self.clock.lock();
        clock.client_to_server_micros(clock.clock().now_micros())
    }

    fn seek_limit(&self) -> Option<u64> {
        self.controller.as_ref()?.seek_max_ms
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::ServerState(ServerState { metadata, controller, color }) => {
                let now = self.now();
                if let Some(metadata) = metadata {
                    let at = metadata.timestamp;
                    self.metadata.receive(metadata, at, now);
                }
                if let Some(color) = color {
                    let at = color.timestamp;
                    self.colours.receive(color, at, now);
                }
                if controller.is_some() {
                    self.controller = controller;
                }
            }
            Message::GroupUpdate(GroupUpdate { playback_state: Some(state), .. }) => self.playing = state == GroupState::Playing,
            Message::ServerActivate(activation) => self.activate(&activation),
            _ => return,
        }
        self.changed = true;
    }

    fn handle_artwork<P: Send + 'static>(&mut self, event: ArtworkEvent<P>) {
        match event {
            ArtworkEvent::Start(_) => {}
            ArtworkEvent::Data(work) => match self.assembler.receive(work.timestamp(), work.data()) {
                Some(Artwork::Announced) => self.cover.waiting = None,
                Some(Artwork::Image { at, image }) => {
                    self.cover.receive(image, at, self.now());
                    self.changed = true;
                }
                None => {}
            },
            ArtworkEvent::End => self.forget_cover(),
        }
    }

    fn forget_cover(&mut self) {
        self.cover = Scheduled::default();
        self.assembler.reset();
        self.changed = true;
    }

    /// The image to show now, or nothing.
    fn cover(&self) -> &[u8] {
        self.cover.current.as_deref().unwrap_or_default()
    }

    /// Forgets the state of roles that are no longer active.
    fn activate(&mut self, activation: &ServerActivate) {
        if !activation.is_active("metadata@v1") {
            self.metadata = Scheduled::default();
        }
        if !activation.is_active("color@v1") {
            self.colours = Scheduled::default();
        }
        if !activation.is_active("artwork@v1") {
            self.forget_cover();
        }
        if !activation.is_active("controller@v1") {
            self.controller = None;
        }
    }

    /// Returns whether there is something new to show.
    fn advance(&mut self) -> bool {
        let now = self.now();
        let due = [self.metadata.advance(now), self.colours.advance(now), self.cover.advance(now)].contains(&true);
        let settled = self.guessed && now.is_some();
        std::mem::take(&mut self.changed) || due || settled
    }

    /// How long nothing will happen by itself.
    fn wait(&self) -> Duration {
        if self.guessed {
            return CLOCK_RETRY;
        }
        let next = [self.metadata.waiting.as_ref().map(|(at, _)| *at), self.colours.waiting.as_ref().map(|(at, _)| *at), self.cover.waiting.as_ref().map(|(at, _)| *at)].into_iter().flatten().min();
        match (next, self.now()) {
            (Some(at), Some(now)) => Duration::from_micros((at - now).max(0) as u64).min(LONGEST_WAIT),
            (Some(_), None) => CLOCK_RETRY,
            (None, _) => Duration::from_secs(3600),
        }
    }

    fn state(&mut self, muted: bool) -> PlaybackState {
        let now = self.now();
        let today = chrono::Utc::now().timestamp_millis();
        let mut state = PlaybackState { server: self.server.clone(), playing: self.playing, muted, measured: today, speed: 1., ..Default::default() };
        self.guessed = false;
        if let Some(metadata) = &self.metadata.current {
            state.title = metadata.title.clone().unwrap_or_default();
            state.artist = metadata.artist.clone().or_else(|| metadata.album_artist.clone()).unwrap_or_default();
            state.album = metadata.album.clone().unwrap_or_default();
            state.artwork = metadata.artwork_url.clone().unwrap_or_default();
            if let Some(progress) = &metadata.progress {
                state.position = progress.track_progress as f64 / 1000.;
                state.length = progress.track_duration.max(0) as f64 / 1000.;
                state.speed = f64::from(progress.playback_speed) / 1000.;
                // Speed 0 is a pause, whatever the group says.
                state.playing &= progress.playback_speed != 0;
                match now {
                    Some(now) => state.measured = today - (now - metadata.timestamp) / 1000,
                    None => self.guessed = true,
                }
            }
        }
        if let Some(controller) = &self.controller {
            state.commands.clone_from(&controller.supported_commands);
            state.shuffle = controller.shuffle;
            state.repeat = match controller.repeat {
                RepeatMode::Off => Repeat::Off,
                RepeatMode::One => Repeat::One,
                RepeatMode::All => Repeat::All,
            };
        }
        if let Some(colours) = &self.colours.current {
            state.colours = Colours {
                background_dark: colours.background_dark,
                background_light: colours.background_light,
                on_dark: colours.on_dark,
                on_light: colours.on_light,
                primary: colours.primary,
                accent: colours.accent,
            };
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_state_waits_for_its_time() {
        let mut state = Scheduled::default();
        // The first one applies at once, even if it lies ahead.
        state.receive("a", 500, Some(100));
        assert_eq!(state.current, Some("a"));
        state.receive("b", 300, Some(100));
        assert!(!state.advance(Some(299)));
        assert_eq!(state.current, Some("a"));
        // A newer one replaces the one that waits.
        state.receive("c", 400, Some(200));
        assert!(!state.advance(Some(399)));
        assert!(state.advance(Some(400)));
        assert_eq!(state.current, Some("c"));
        // One for now cancels the one that waits.
        state.receive("d", 900, Some(500));
        state.receive("e", 500, Some(500));
        assert!(!state.advance(Some(1000)));
        assert_eq!(state.current, Some("e"));
    }

    #[test]
    fn ducking_is_gradual_and_reversible() {
        let ducked = Arc::new(AtomicBool::new(false));
        let mut duck = Duck::new(ducked.clone(), 1000, 2);
        let mut play = |frames: usize| {
            let mut samples = vec![1_f32; frames * 2];
            duck.apply(&mut samples);
            samples
        };
        assert!(play(10).iter().all(|sample| *sample == 1.));
        ducked.store(true, Ordering::Relaxed);
        let down = play(200);
        assert!(down[0] > 0.98 && down[0] == down[1], "no click, and both channels alike");
        assert_eq!(down[398], DUCKED);
        ducked.store(false, Ordering::Relaxed);
        let up = play(700);
        assert!(up[0] < 0.2);
        assert_eq!(up[1398], 1.);
    }

    #[test]
    fn a_pause_keeps_the_track() {
        let mut track = Track::new("Server".into(), Arc::default());
        let message = |text: &str| serde_json::from_str::<Message>(text).unwrap();
        track.handle(message(r#"{"type": "group/update", "payload": {"playback_state": "playing"}}"#));
        track.handle(message(r#"{"type": "server/state", "payload": {"metadata": {"timestamp": 1, "title": "Song", "artist": "Band", "progress": {"track_progress": 5000, "track_duration": 60000, "playback_speed": 1000}}, "color": {"timestamp": 1, "primary": [1, 2, 3]}}}"#));
        let state = track.state(false);
        assert_eq!((state.playing, state.title.as_str(), state.position, state.length), (true, "Song", 5., 60.));
        assert_eq!(state.colours.primary, Some([1, 2, 3]));
        // Only the metadata comes again; the colours stay.
        track.handle(message(r#"{"type": "server/state", "payload": {"metadata": {"timestamp": 1, "title": "Song", "progress": {"track_progress": 6000, "track_duration": 60000, "playback_speed": 0}}}}"#));
        let state = track.state(false);
        assert_eq!((state.playing, state.has_track(), state.artist.as_str()), (false, true, ""));
        assert_eq!(state.colours.primary, Some([1, 2, 3]));
        // Without the roles, nothing is known.
        track.handle(message(r#"{"type": "server/activate", "payload": {"activities": ["playback"], "active_roles": ["player@v1"]}}"#));
        assert_eq!((track.state(false).title.as_str(), track.state(false).colours), ("", Colours::default()));
    }
}
