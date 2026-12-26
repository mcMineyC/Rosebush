//! Plays the videos in the views of apps. `ffmpeg` runs as a process of its own for each, and sends pictures and sound in one stream.
//! The pictures go through `frames.rs` into `Apps.videos`, and the sound to `rosebush`, which owns the speaker.
//! To pause or to move to another place, the process ends, and a new one starts from there.
use crate::apps::Place;
use crate::frames::{Colours, Frame, Painter};
use crate::{AppVideo, Apps as Screen, MainWindow};
use rosebush_protocol::apps::{Control, Node, is_video_address};
use rosebush_protocol::{FILM_RATE, film_socket_path, home_directory};
use serde_json::{Value, json};
use slint::{ComponentHandle, GraphicsAPI, Model, ModelRc, RenderingState, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// A Raspberry Pi has enough to do with these.
const MOST_AT_ONCE: usize = 4;
/// `ffmpeg` makes larger pictures smaller. For others that would be more work than to hand them on whole.
const LARGEST: (u32, u32) = (1920, 1080);
/// The processor decodes pictures with fewer pixels as well by itself, without a second start.
const WORTH_HARDWARE: usize = 640 * 480;
/// So long may a decoder in hardware take for its first picture.
const HARDWARE_LIMIT: Duration = Duration::from_secs(5);
const FASTEST: u32 = 30;
/// Pictures and sound are read this many seconds before their time.
const AHEAD: f64 = 0.3;
/// A picture that comes this much too late moves everything after it.
const PATIENCE: f64 = 0.25;
/// The network may be silent for so many microseconds.
const NETWORK_LIMIT: &str = "15000000";
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Tells an app what happened to its video.
type Tell = dyn Fn(&Place, &str, Value);

pub struct Videos {
    ui: slint::Weak<MainWindow>,
    tell: Box<Tell>,
    /// By slot. A slot is used again when its video has gone.
    entries: RefCell<Vec<Option<Entry>>>,
    shown: Rc<VecModel<AppVideo>>,
    /// The places that someone sees.
    open: RefCell<BTreeSet<Place>>,
    last: Cell<u64>,
    /// Exists while the window has an OpenGL context.
    painter: RefCell<Option<Painter>>,
    /// The window draws without OpenGL, so the processor has to do it.
    plain: Cell<bool>,
}

struct Entry {
    place: Place,
    id: String,
    /// As the app wants it.
    node: Node,
    size: (f32, f32),
    playing: bool,
    muted: bool,
    ended: bool,
    position: f32,
    length: f32,
    problem: String,
    /// Whether this process has shown a picture.
    drawn: bool,
    /// The latest picture, until the window draws.
    fresh: Option<Frame>,
    decoder: Arc<Mutex<Decoder>>,
    session: Option<Session>,
    told: Option<(&'static str, bool)>,
}

/// What decodes a video. The first process finds out what is in it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Decoder {
    Unknown,
    Software,
    Hardware,
}

/// What the threads of a session say.
enum Update {
    Picture(Frame, f32),
    Length(f32),
    /// Other music took the speaker, or there is none.
    Silenced,
    Ended,
    Failed(String),
}

thread_local! {
    /// For the updates, which come from other threads.
    static THIS: RefCell<Weak<Videos>> = const { RefCell::new(Weak::new()) };
}

impl Videos {
    pub fn new(ui: &MainWindow, tell: impl Fn(&Place, &str, Value) + 'static) -> Rc<Self> {
        let shown = Rc::new(VecModel::default());
        ui.global::<Screen>().set_videos(ModelRc::from(shown.clone()));
        let videos = Rc::new(Self { ui: ui.as_weak(), tell: Box::new(tell), entries: RefCell::default(), shown, open: RefCell::default(), last: Cell::default(), painter: RefCell::default(), plain: Cell::default() });
        THIS.with_borrow_mut(|this| *this = Rc::downgrade(&videos));
        let weak = Rc::downgrade(&videos);
        ui.global::<Screen>().on_control_video(move |slot, action, value| {
            if let Some(videos) = weak.upgrade() {
                videos.control(slot, &action, value);
            }
        });
        let weak = Rc::downgrade(&videos);
        let notified = ui.window().set_rendering_notifier(move |state, api| {
            if let Some(videos) = weak.upgrade() {
                videos.draw(&state, api);
            }
        });
        videos.plain.set(notified.is_err());
        videos
    }

    /// The window is about to draw, or its context comes or goes.
    fn draw(&self, state: &RenderingState, api: &GraphicsAPI) {
        match state {
            RenderingState::RenderingSetup => {
                let painter = match api {
                    // SAFETY: the context is current, and its functions are those of OpenGL.
                    GraphicsAPI::NativeOpenGL { get_proc_address } => Painter::new(unsafe { glow::Context::from_loader_function_cstr(|name| get_proc_address(name)) }),
                    _ => Err("the window does not use OpenGL".into()),
                };
                self.plain.set(painter.is_err());
                *self.painter.borrow_mut() = painter.inspect_err(|error| log::warn!("The processor draws the videos: {error}")).ok();
            }
            RenderingState::BeforeRendering => self.paint(),
            RenderingState::RenderingTeardown => {
                if let Some(painter) = self.painter.take() {
                    for index in 0..self.shown.row_count() {
                        self.show_picture(index, Default::default());
                    }
                    painter.end();
                }
            }
            _ => {}
        }
    }

    fn paint(&self) {
        let (mut painter, mut entries) = (self.painter.borrow_mut(), self.entries.borrow_mut());
        let (Some(painter), Some(ui)) = (&mut *painter, self.ui.upgrade()) else { return };
        painter.keep(|index| entries.get(index).is_some_and(Option::is_some));
        let scale = ui.window().scale_factor();
        for (index, entry) in entries.iter_mut().enumerate().filter_map(|(index, entry)| Some((index, entry.as_mut()?))) {
            let Some(frame) = entry.fresh.take() else { continue };
            // The whole screen shows the same pictures.
            let size = if entry.node.controls.contains(&Control::FullScreen) { (1024., 600.) } else { entry.size };
            match painter.paint(index, &frame, (size.0 * scale, size.1 * scale)) {
                Ok(image) => {
                    if self.show_picture(index, image) {
                        // It came too late for this time.
                        ui.window().request_redraw();
                    }
                }
                Err(error) => {
                    log::warn!("The processor draws the videos: {error}");
                    self.plain.set(true);
                }
            }
        }
    }

    /// Returns whether that is another one than before.
    fn show_picture(&self, index: usize, picture: slint::Image) -> bool {
        let Some(mut row) = self.shown.row_data(index).filter(|row| row.picture != picture) else { return false };
        row.picture = picture;
        self.shown.set_row_data(index, row);
        true
    }

    /// Takes over what the app shows in this place now. Videos that were there already go on. New ones start with the next `refresh`, once
    /// `slot` has told how large they are.
    pub fn take(&self, place: &Place, root: Option<&Node>) {
        let mut wanted = Vec::new();
        if let Some(root) = root {
            collect(root, &mut wanted);
        }
        let mut entries = self.entries.borrow_mut();
        for slot in entries.iter_mut() {
            if slot.as_ref().is_some_and(|entry| entry.place == *place && !wanted.iter().any(|node| node.id == entry.id)) {
                *slot = None;
            }
        }
        for node in wanted {
            match entries.iter_mut().flatten().find(|entry| entry.place == *place && entry.id == node.id) {
                Some(entry) => entry.change(node),
                None => {
                    let entry = Entry::new(place.clone(), node);
                    match entries.iter().position(Option::is_none) {
                        Some(free) => entries[free] = Some(entry),
                        None => entries.push(Some(entry)),
                    }
                }
            }
        }
    }

    /// Where the window finds this video in `Apps.videos`, counted from 1. Also notes how large it is.
    pub fn slot(&self, place: &Place, id: &str, size: (f32, f32)) -> i32 {
        let mut entries = self.entries.borrow_mut();
        let found = entries.iter_mut().enumerate().find_map(|(index, entry)| entry.as_mut().filter(|entry| entry.place == *place && entry.id == id).map(|entry| (index, entry)));
        found.map_or(0, |(index, entry)| {
            entry.size = size;
            index as i32 + 1
        })
    }

    /// Only videos that someone sees play. The others wait where they are.
    pub fn follow(&self, open: BTreeSet<Place>, exists: impl Fn(&Place) -> bool) {
        *self.open.borrow_mut() = open;
        for slot in self.entries.borrow_mut().iter_mut() {
            if slot.as_ref().is_some_and(|entry| !exists(&entry.place)) {
                *slot = None;
            }
        }
        self.refresh();
    }

    fn control(&self, slot: i32, action: &str, value: f32) {
        if let Ok(index) = usize::try_from(slot - 1)
            && let Some(Some(entry)) = self.entries.borrow_mut().get_mut(index)
        {
            match action {
                "play" => entry.set_playing(!entry.playing),
                "mute" => entry.set_muted(!entry.muted),
                "seek" => entry.seek(value),
                _ => {}
            }
        }
        self.refresh();
    }

    fn update(&self, number: u64, update: Update) {
        {
            let mut entries = self.entries.borrow_mut();
            let Some((index, entry)) = entries.iter_mut().enumerate().find_map(|(index, entry)| entry.as_mut().filter(|entry| entry.session.as_ref().is_some_and(|session| session.number == number)).map(|entry| (index, entry))) else {
                return;
            };
            match update {
                Update::Picture(frame, position) => {
                    (entry.position, entry.drawn) = (position, true);
                    if self.plain.get() {
                        self.show_picture(index, frame.to_image());
                    } else {
                        entry.fresh = Some(frame);
                        match self.painter.borrow_mut().as_mut().and_then(|painter| painter.next(index)) {
                            Some(image) => drop(self.show_picture(index, image)),
                            None => self.ui.upgrade().into_iter().for_each(|ui| ui.window().request_redraw()),
                        }
                    }
                }
                // A stream may tell how much of it there is so far.
                Update::Length(length) => entry.length = if entry.node.live { 0. } else { length },
                Update::Silenced => entry.set_muted(true),
                // It was there, so it may come back. A stream that cannot start at all has a real problem.
                Update::Ended | Update::Failed(_) if entry.node.live && entry.drawn => {
                    entry.session = None;
                    entry.drawn = false;
                    thread::spawn(|| {
                        thread::sleep(RECONNECT_DELAY);
                        let _ = slint::invoke_from_event_loop(|| {
                            if let Some(videos) = THIS.with_borrow(Weak::upgrade) {
                                videos.refresh();
                            }
                        });
                    });
                    drop(entries);
                    return self.show();
                }
                Update::Ended if entry.node.live => entry.fail("The stream has no pictures".into()),
                Update::Ended => {
                    entry.session = None;
                    entry.position = if entry.node.repeat { 0. } else { entry.length };
                    (entry.playing, entry.ended) = (entry.node.repeat, !entry.node.repeat);
                }
                Update::Failed(problem) => entry.fail(problem),
            }
        }
        self.refresh();
    }

    /// Starts and ends processes, so that they fit to what should play.
    pub fn refresh(&self) {
        {
            let open = self.open.borrow();
            let mut entries = self.entries.borrow_mut();
            for entry in entries.iter_mut().flatten() {
                if !entry.playing || !open.contains(&entry.place) {
                    entry.session = None;
                    entry.drawn = false;
                }
            }
            let mut running = entries.iter().flatten().filter(|entry| entry.session.is_some()).count();
            for entry in entries.iter_mut().flatten().filter(|entry| entry.playing && entry.size.0 > 0. && open.contains(&entry.place)) {
                if entry.session.is_some() {
                    continue;
                }
                if running == MOST_AT_ONCE {
                    entry.fail(format!("Only {MOST_AT_ONCE} videos can play at once"));
                    continue;
                }
                running += 1;
                self.last.set(self.last.get() + 1);
                entry.session = Some(Session::start(self.last.get(), entry));
            }
        }
        self.show();
    }

    /// Tells the window and the apps.
    fn show(&self) {
        let open = self.open.borrow();
        let mut entries = self.entries.borrow_mut();
        let mut news = Vec::new();
        let mut keeps_awake = false;
        for (index, entry) in entries.iter_mut().enumerate() {
            let old = self.shown.row_data(index);
            let row = entry.as_ref().map_or_else(AppVideo::default, |entry| entry.row(old.as_ref()));
            match old {
                None => self.shown.push(row),
                Some(old) if old != row => self.shown.set_row_data(index, row),
                Some(_) => {}
            }
            let Some(entry) = entry else { continue };
            // What goes on for ever must not.
            keeps_awake |= entry.session.is_some() && !entry.node.live && !entry.node.repeat;
            if let Some(state) = entry.state() && entry.told != Some((state, entry.muted)) {
                entry.told = Some((state, entry.muted));
                let mut event = json!({"state": state, "position": entry.position, "length": if entry.length > 0. { json!(entry.length) } else { Value::Null }, "muted": entry.muted});
                if !entry.problem.is_empty() {
                    event["error"] = json!(entry.problem);
                }
                news.push((entry.place.clone(), entry.id.clone(), event));
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            let screen = ui.global::<Screen>();
            screen.set_video_plays(keeps_awake);
            let full = usize::try_from(screen.get_full_video() - 1).ok();
            let stays = full.and_then(|full| entries.get(full)?.as_ref()).is_some_and(|entry| open.contains(&entry.place) && entry.node.controls.contains(&Control::FullScreen));
            if full.is_some() && !stays {
                screen.set_full_video(0);
            }
        }
        drop((open, entries));
        for (place, id, event) in news {
            (self.tell)(&place, &id, event);
        }
    }
}

fn collect<'a>(node: &'a Node, videos: &mut Vec<&'a Node>) {
    if node.kind == rosebush_protocol::apps::Kind::Video {
        videos.push(node);
    }
    node.children.iter().for_each(|child| collect(child, videos));
}

impl Entry {
    fn new(place: Place, node: &Node) -> Self {
        Self {
            place,
            id: node.id.clone(),
            size: (0., 0.),
            playing: node.playing.unwrap_or(true),
            muted: node.muted,
            ended: false,
            position: node.position.unwrap_or_default().max(0.),
            length: 0.,
            problem: String::new(),
            drawn: false,
            fresh: None,
            decoder: Arc::new(Mutex::new(Decoder::Unknown)),
            session: None,
            told: None,
            node: node.clone(),
        }
    }

    /// Only what the app has changed counts, because someone may have paused the video since.
    fn change(&mut self, node: &Node) {
        let old = std::mem::replace(&mut self.node, node.clone());
        if (&old.src, old.live) != (&node.src, node.live) {
            // Its session ends with it. The size comes later.
            *self = Self { size: self.size, ..Self::new(self.place.clone(), node) };
            return;
        }
        if old.muted != node.muted {
            self.set_muted(node.muted);
        }
        if old.position != node.position && let Some(position) = node.position {
            self.seek(position);
        }
        if old.playing != node.playing {
            self.set_playing(node.playing.unwrap_or(true));
        }
    }

    fn set_playing(&mut self, playing: bool) {
        if playing && !self.playing && self.ended {
            self.position = 0.;
        }
        if playing != self.playing {
            (self.playing, self.ended) = (playing, false);
            self.problem.clear();
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(session) = &self.session {
            session.shared.muted.store(muted, Relaxed);
        }
    }

    fn seek(&mut self, position: f32) {
        if self.node.live {
            return;
        }
        // At the very end there is no picture any more.
        self.position = position.clamp(0., if self.length > 0. { (self.length - 0.1).max(0.) } else { f32::MAX });
        (self.session, self.drawn, self.ended, self.told) = (None, false, false, None);
    }

    fn fail(&mut self, problem: String) {
        log::warn!("The video {} of {} does not play: {problem}", self.id, self.place.0);
        (self.session, self.playing, self.problem) = (None, false, problem);
    }

    /// For the app. `None` while it is still loading.
    fn state(&self) -> Option<&'static str> {
        match () {
            () if !self.problem.is_empty() => Some("failed"),
            () if self.ended => Some("ended"),
            () if !self.playing => Some("paused"),
            () if self.drawn => Some("playing"),
            () => None,
        }
    }

    /// Keeps the picture of the old row.
    fn row(&self, old: Option<&AppVideo>) -> AppVideo {
        let can = |control| self.node.controls.contains(&control);
        // A slot can have shown another video before.
        let key = format!("{}/{}/{}/{}", self.place.0, self.place.1, self.id, self.node.src);
        AppVideo {
            picture: old.filter(|old| old.key == key.as_str()).map(|old| old.picture.clone()).unwrap_or_default(),
            key: key.into(),
            playing: self.playing,
            loading: self.session.is_some() && !self.drawn || self.session.is_none() && self.playing,
            muted: self.muted,
            live: self.node.live,
            position: self.position,
            length: self.length,
            problem: if self.problem.is_empty() { "" } else { "This video does not play" }.into(),
            can_play: can(Control::Play),
            can_seek: can(Control::Seek) && !self.node.live && self.length > 0.,
            shows_time: can(Control::Time),
            can_mute: can(Control::Sound),
            can_fill: can(Control::FullScreen),
        }
    }
}

// A process and its threads

/// Dropping this ends the process.
struct Session {
    number: u64,
    shared: Arc<Shared>,
}

struct Shared {
    over: AtomicBool,
    muted: AtomicBool,
    child: Mutex<Option<Child>>,
    /// A picture is on its way to the window, which has not drawn it yet.
    pending: AtomicBool,
    /// The moment of the beginning of the stream, as if it had always run without a pause.
    clock: Mutex<Option<Instant>>,
    /// `ffmpeg` says this shortly before the first picture.
    colours: Mutex<Option<Colours>>,
    /// The time of the latest picture that has arrived.
    reached: Mutex<Option<f64>>,
    decoder: Arc<Mutex<Decoder>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.over.store(true, Relaxed);
        self.shared.kill();
    }
}

impl Session {
    fn start(number: u64, entry: &Entry) -> Self {
        let shared = Arc::new(Shared { over: AtomicBool::new(false), muted: AtomicBool::new(entry.muted), child: Mutex::default(), pending: AtomicBool::new(false), clock: Mutex::default(), colours: Mutex::default(), reached: Mutex::default(), decoder: entry.decoder.clone() });
        let (node, start) = (entry.node.clone(), entry.position);
        let running = shared.clone();
        thread::spawn(move || {
            let update = match run_best(number, &running, &node, start) {
                Ok(()) => Update::Ended,
                Err(problem) => Update::Failed(problem),
            };
            running.tell(number, update);
        });
        Self { number, shared }
    }
}

fn command(node: &Node, start: f32, decoder: Option<&str>) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostats", "-nostdin", "-loglevel", "level+info"]);
    if node.live {
        command.args(["-fflags", "nobuffer", "-flags", "low_delay", "-analyzeduration", "1000000", "-probesize", "1000000"]);
    } else if start > 0. {
        command.args(["-ss", &format!("{start:.3}")]);
    }
    if let Some(decoder) = decoder {
        command.args(["-c:v", decoder]);
    }
    if is_video_address(&node.src) {
        if node.src.starts_with("rtsp") {
            command.args(["-rtsp_transport", "tcp", "-timeout", NETWORK_LIMIT]);
        } else {
            command.args(["-rw_timeout", NETWORK_LIMIT]);
        }
        // A playlist from the network must not lead to the files of this computer.
        command.args(["-protocol_whitelist", "http,https,httpproxy,rtsp,rtp,udp,tcp,tls,crypto,data", "-i", &node.src]);
    } else {
        command.args(["-protocol_whitelist", "file,crypto,data", "-i", &format!("file:{}", node.src)]);
    }
    let (width, height) = LARGEST;
    let filter = format!("scale=iw*sar:ih,scale=w='min({width},iw)':h='min({height},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1");
    command.args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn", "-vf", &filter, "-sws_flags", "fast_bilinear", "-fpsmax", &FASTEST.to_string()]);
    command.args(["-c:v", "rawvideo", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", "-ar", &FILM_RATE.to_string(), "-ac", "2"]);
    command.args(["-max_interleave_delta", "500000", "-flush_packets", "1", "-f", "avi", "pipe:1"]);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

impl Shared {
    fn tell(self: &Arc<Self>, number: u64, update: Update) {
        if self.over.load(Relaxed) {
            return;
        }
        let shared = self.clone();
        let _ = slint::invoke_from_event_loop(move || {
            shared.pending.store(false, Relaxed);
            if let Some(videos) = THIS.with_borrow(Weak::upgrade) {
                videos.update(number, update);
            }
        });
    }

    /// They come another way than the pictures, but at the same time.
    fn wait_for_colours(&self, height: usize) -> Colours {
        for _ in 0..50 {
            if let Some(colours) = *self.colours.lock().unwrap() {
                return colours;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Colours::new("", height)
    }

    fn kill(&self) {
        if let Some(child) = &mut *self.child.lock().unwrap() {
            let _ = child.kill();
        }
    }

    /// `running` is there as long as this process plays.
    fn choose_decoder(self: &Arc<Self>, video: &str, running: &std::sync::Weak<()>) {
        let mut decoder = self.decoder.lock().unwrap();
        match *decoder {
            Decoder::Unknown if hardware().is_some() && suits_hardware(video) => {
                *decoder = Decoder::Hardware;
                // The next one uses it.
                self.kill();
            }
            Decoder::Unknown => *decoder = Decoder::Software,
            Decoder::Software => {}
            Decoder::Hardware => {
                // It can also wait for ever.
                let (shared, running) = (self.clone(), running.clone());
                thread::spawn(move || {
                    thread::sleep(HARDWARE_LIMIT);
                    if running.strong_count() > 0 && shared.reached.lock().unwrap().is_none() {
                        shared.kill();
                    }
                });
            }
        }
    }

    /// Seconds since the beginning of the stream.
    fn now(&self) -> f64 {
        let start = self.clock.lock().unwrap().get_or_insert_with(Instant::now).to_owned();
        start.elapsed().as_secs_f64()
    }

    /// Makes `now` say this.
    fn set_now(&self, now: f64) {
        *self.clock.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs_f64(now.max(0.)));
    }
}

/// The name that `ffmpeg` has for the decoder for H.264 in this computer, or none. A Raspberry Pi up to 4 has one.
fn hardware() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    let find = || match std::env::var("ROSEBUD_VIDEO_DECODER") {
        Ok(name) => Some(name).filter(|name| !name.is_empty()),
        Err(_) => std::fs::read_to_string("/sys/class/video4linux/video10/name").is_ok_and(|name| name.contains("bcm2835-codec-decode")).then(|| "h264_v4l2m2m".to_owned()),
    };
    NAME.get_or_init(find).as_deref()
}

/// Whether the hardware can and should decode this, by what `ffmpeg` says about it: "h264 (High), yuv420p(progressive), 1280x720, …".
fn suits_hardware(video: &str) -> bool {
    let mut parts = video.split(", ").map(|part| part.split([' ', '(']).next().unwrap_or_default());
    let size = parts.clone().find_map(|part| part.split_once('x').and_then(|(width, height)| Some((width.parse::<usize>().ok()?, height.parse::<usize>().ok()?))));
    parts.next() == Some("h264") && parts.any(|part| part == "yuv420p" || part == "yuvj420p") && size.is_some_and(|(width, height)| width * height > WORTH_HARDWARE && width <= 1920 && height <= 1088)
}

/// Plays one stream until its end, with hardware if that works. Fails if it has none.
fn run_best(number: u64, shared: &Arc<Shared>, node: &Node, mut start: f32) -> Result<(), String> {
    let decoder = || *shared.decoder.lock().unwrap();
    loop {
        let before = decoder();
        let name = hardware().filter(|_| before == Decoder::Hardware);
        let result = run(number, shared, command(node, start, name), start, node.live);
        let reached = shared.reached.lock().unwrap().take();
        if shared.over.load(Relaxed) {
            return result;
        }
        if name.is_some() && (reached.is_none() || result.is_err() && !node.live) {
            log::info!("The hardware does not decode the video {}, so the processor does: {}", node.id, result.err().unwrap_or_default());
            *shared.decoder.lock().unwrap() = Decoder::Software;
            start += reached.unwrap_or_default() as f32;
        } else if before == decoder() || before != Decoder::Unknown || decoder() != Decoder::Hardware {
            return result;
        }
        // Another process starts, with its own time.
        *shared.clock.lock().unwrap() = None;
        *shared.colours.lock().unwrap() = None;
    }
}

/// Plays one stream until its end. Fails if it has none.
fn run(number: u64, shared: &Arc<Shared>, mut command: Command, start: f32, live: bool) -> Result<(), String> {
    let mut child = command.spawn().map_err(|error| if error.kind() == ErrorKind::NotFound { "ffmpeg is not installed".to_owned() } else { format!("Could not start ffmpeg: {error}") })?;
    let (output, errors) = (child.stdout.take().expect("it is piped"), child.stderr.take().expect("it is piped"));
    *shared.child.lock().unwrap() = Some(child);
    if shared.over.load(Relaxed) {
        // It ended before the process was known.
        shared.child.lock().unwrap().as_mut().map(Child::kill);
    }
    let listener = shared.clone();
    let running = Arc::new(());
    let watched = Arc::downgrade(&running);
    let said = thread::spawn(move || listen(number, &listener, errors, &watched));
    let played = play(number, shared, output, start, live);
    drop(running);
    // The process may still wait to write.
    let ended = {
        let mut child = shared.child.lock().unwrap().take().expect("only this takes it");
        if played.is_err() {
            let _ = child.kill();
        }
        child.wait()
    };
    let problem = said.join().unwrap_or_default();
    match (played, ended) {
        (Ok(()), Ok(status)) if status.success() => Ok(()),
        (Err(error), _) if problem.is_empty() => Err(error.to_string()),
        _ => Err(if problem.is_empty() { "ffmpeg stopped".into() } else { problem }),
    }
}

/// Reads what `ffmpeg` says, and returns the last problem.
fn listen(number: u64, shared: &Arc<Shared>, errors: ChildStderr, running: &std::sync::Weak<()>) -> String {
    let mut problem = String::new();
    let mut lines = BufReader::new(errors).split(b'\n').map_while(Result::ok);
    let mut length_known = false;
    // What goes in comes first, and then what comes out.
    let (mut input_known, mut is_output) = (false, false);
    lines.by_ref().for_each(|line| {
        let line = String::from_utf8_lossy(&line);
        if !length_known && let Some(length) = line.split_once("Duration: ").map(|(_, rest)| seconds(rest)) {
            length_known = true;
            if let Some(length) = length {
                shared.tell(number, Update::Length(length));
            }
        }
        is_output |= line.contains("Output #0");
        if let Some((_, video)) = line.split_once(": Video: ") {
            if is_output {
                *shared.colours.lock().unwrap() = Some(read_colours(video));
            } else if !input_known {
                input_known = true;
                shared.choose_decoder(video, running);
            }
        }
        if let Some((_, text)) = line.split_once("[error] ").or_else(|| line.split_once("[fatal] ")) {
            // Some name the address, which can have a password in it.
            problem = text.split("://").next().unwrap_or_default().trim().to_owned();
            log::debug!("ffmpeg: {problem}");
        }
    });
    problem
}

/// From "rawvideo (I420 / 0x30323449), yuv420p(tv, bt709, progressive), 1280x720 …".
fn read_colours(video: &str) -> Colours {
    let notes = video.split_once("yuv420p(").and_then(|(_, rest)| rest.split(')').next()).unwrap_or_default();
    let height = video.split(", ").find_map(|part| part.split(' ').next()?.split_once('x')?.1.parse().ok());
    Colours::new(notes, height.unwrap_or_default())
}

/// "00:01:05.50, start: …" in seconds. `None` for "N/A".
fn seconds(text: &str) -> Option<f32> {
    let parts: Vec<f32> = text.split(',').next()?.trim().split(':').map(str::parse).collect::<Result<_, _>>().ok()?;
    (parts.len() == 3).then(|| parts[0] * 3600. + parts[1] * 60. + parts[2])
}

struct Picture {
    time: f64,
    /// Empty if it is the same as the one before.
    bytes: Vec<u8>,
}

fn play(number: u64, shared: &Arc<Shared>, output: ChildStdout, start: f32, live: bool) -> std::io::Result<()> {
    let mut stream = BufReader::with_capacity(1 << 16, output);
    let format = read_header(&mut stream)?;
    let (sender, pictures) = mpsc::sync_channel(((AHEAD * format.rate) as usize).clamp(2, 10));
    let presenter = {
        let shared = shared.clone();
        thread::spawn(move || present(number, &shared, &format, &pictures, start))
    };
    let mut sound = Sound::default();
    let mut count = 0_u64;
    let result = loop {
        let Some((kind, length)) = read_chunk(&mut stream)? else { break Ok(()) };
        // Chunks have an even length.
        let whole = length + length % 2;
        let mut bytes = Vec::with_capacity(whole);
        if stream.by_ref().take(whole as u64).read_to_end(&mut bytes)? < whole {
            break Ok(());
        }
        bytes.truncate(length);
        match &kind {
            b"00dc" | b"00db" => {
                if length != 0 && length != Frame::length(format.width, format.height) {
                    break Err(Error::new(ErrorKind::InvalidData, "ffmpeg sent half a picture"));
                }
                let picture = Picture { time: count as f64 / format.rate, bytes };
                count += 1;
                *shared.reached.lock().unwrap() = Some(picture.time);
                // This starts the clock.
                let now = shared.now();
                let gone = match sender.try_send(picture) {
                    Ok(()) => false,
                    Err(TrySendError::Full(picture)) => {
                        // What happens now comes no faster than it plays, unless this is late.
                        if live && picture.time - now > AHEAD {
                            shared.set_now(picture.time - AHEAD / 2.);
                        }
                        sender.send(picture).is_err()
                    }
                    Err(TrySendError::Disconnected(_)) => true,
                };
                if gone {
                    break Ok(());
                }
            }
            b"01wb" => {
                if !sound.play(shared, &bytes) {
                    shared.muted.store(true, Relaxed);
                    shared.tell(number, Update::Silenced);
                }
            }
            b"idx1" => break Ok(()),
            _ => {}
        }
    };
    drop(sender);
    // The last pictures still have their time.
    let _ = presenter.join();
    result
}

/// Hands every picture to the window at its time.
fn present(number: u64, shared: &Arc<Shared>, format: &Format, pictures: &Receiver<Picture>, start: f32) {
    let mut colours = None;
    for picture in pictures {
        loop {
            if shared.over.load(Relaxed) {
                return;
            }
            let early = picture.time - shared.now();
            if early <= 0. {
                if early < -PATIENCE {
                    // The network or the processor was too slow. Everything goes on from here.
                    shared.set_now(picture.time);
                }
                break;
            }
            thread::sleep(Duration::from_secs_f64(early.min(0.1)));
        }
        // A window that is still busy with the last one leaves this one out.
        if picture.bytes.is_empty() || shared.pending.swap(true, Relaxed) {
            continue;
        }
        let colours = *colours.get_or_insert_with(|| shared.wait_for_colours(format.height));
        let frame = Frame { width: format.width, height: format.height, colours, bytes: picture.bytes };
        shared.tell(number, Update::Picture(frame, start + picture.time as f32));
    }
}

/// The way of the sound to `rosebush`.
#[derive(Default)]
struct Sound {
    stream: Option<UnixStream>,
    /// Seconds of sound that have arrived.
    time: f64,
}

impl Sound {
    /// Returns false if nobody plays it.
    fn play(&mut self, shared: &Shared, bytes: &[u8]) -> bool {
        let time = self.time;
        self.time += bytes.len() as f64 / (f64::from(FILM_RATE) * 4.);
        if shared.muted.load(Relaxed) {
            self.stream = None;
            return true;
        }
        let sent = match &mut self.stream {
            Some(stream) => stream.write_all(bytes),
            None => UnixStream::connect(film_socket_path(&home_directory())).and_then(|mut stream| {
                stream.set_write_timeout(Some(Duration::from_secs(1)))?;
                // It plays at once, but this was read before its time.
                let early = (time - shared.now()).clamp(0., 1.);
                stream.write_all(&vec![0; (early * f64::from(FILM_RATE)) as usize * 4])?;
                stream.write_all(bytes)?;
                self.stream = Some(stream);
                Ok(())
            }),
        };
        if let Err(error) = &sent {
            log::debug!("The sound of a video ended: {error}");
            self.stream = None;
        }
        sent.is_ok()
    }
}

// The stream, which is an AVI file without an end

#[derive(Clone, Copy, Debug, PartialEq)]
struct Format {
    width: usize,
    height: usize,
    /// Pictures in a second.
    rate: f64,
}

fn number(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or(0, |bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// The name and the length of the next part, or `None` at the end.
fn read_chunk(stream: &mut impl Read) -> std::io::Result<Option<([u8; 4], usize)>> {
    let mut head = [0; 8];
    match stream.read_exact(&mut head) {
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        result => result?,
    }
    Ok(Some(([head[0], head[1], head[2], head[3]], number(&head, 4) as usize)))
}

/// Reads up to the first picture.
fn read_header(stream: &mut impl Read) -> std::io::Result<Format> {
    let invalid = || Error::new(ErrorKind::InvalidData, "ffmpeg sent no video");
    let mut format = Format { width: 0, height: 0, rate: 0. };
    let mut is_video = false;
    while let Some((name, length)) = read_chunk(stream)? {
        match &name {
            // These hold other parts, after a name of their own.
            b"RIFF" | b"LIST" => {
                let mut name = [0; 4];
                stream.read_exact(&mut name)?;
                match &name {
                    b"movi" if format.width > 0 && format.height > 0 && format.width % 2 == 0 && format.height % 2 == 0 && format.rate > 0. => return Ok(format),
                    b"movi" => return Err(invalid()),
                    b"INFO" => drop(std::io::copy(&mut stream.take((length - 4).next_multiple_of(2) as u64), &mut std::io::sink())?),
                    _ => {}
                }
            }
            _ if length > 1 << 16 => return Err(invalid()),
            _ => {
                let mut bytes = vec![0; length.next_multiple_of(2)];
                stream.read_exact(&mut bytes)?;
                match &name {
                    b"strh" => {
                        is_video = bytes.starts_with(b"vids");
                        if is_video {
                            format.rate = f64::from(number(&bytes, 24)) / f64::from(number(&bytes, 20).max(1));
                        }
                    }
                    b"strf" if is_video => {
                        (format.width, format.height) = (number(&bytes, 4) as usize, number(&bytes, 8) as usize);
                    }
                    _ => {}
                }
            }
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosebush_protocol::apps::Kind;

    fn entry(node: &Node) -> Entry {
        Entry::new(("app".into(), "main".into()), node)
    }

    #[test]
    fn what_people_do_stays_until_the_app_changes_it() {
        let film = Node { kind: Kind::Video, id: "film".into(), src: "a.mp4".into(), ..Default::default() };
        let mut entry = entry(&film);
        assert!(entry.playing && !entry.muted);
        entry.set_playing(false);
        entry.set_muted(true);
        entry.length = 60.;
        entry.seek(100.);
        entry.change(&film);
        assert!(!entry.playing && entry.muted && (entry.position - 59.9).abs() < 0.01, "shown again without a change");
        entry.change(&Node { playing: Some(true), position: Some(5.), ..film.clone() });
        assert!(entry.playing && entry.position == 5.);
        entry.change(&Node { src: "b.mp4".into(), ..film });
        assert!(entry.playing && !entry.muted && entry.position == 0. && entry.length == 0., "another film starts anew");
    }

    #[test]
    fn a_film_that_ended_starts_again() {
        let mut entry = entry(&Node::default());
        (entry.playing, entry.ended, entry.position) = (false, true, 60.);
        assert_eq!(entry.state(), Some("ended"));
        entry.set_playing(true);
        assert_eq!((entry.position, entry.state()), (0., None));
    }

    #[test]
    fn lengths_are_read() {
        assert_eq!(seconds("01:01:05.50, start: 0.0, bitrate: 1 kb/s"), Some(3665.5));
        assert_eq!(seconds("N/A, start: 0.0"), None);
    }

    /// Two pictures of 2 × 2 with sound between them, as `ffmpeg` writes them.
    #[test]
    fn the_stream_is_read() {
        let part = |name: &[u8], content: &[u8]| [name, &(content.len() as u32).to_le_bytes(), content].concat();
        let mut header = vec![0; 56];
        header[..4].copy_from_slice(b"vids");
        header[20..24].copy_from_slice(&2_u32.to_le_bytes());
        header[24..28].copy_from_slice(&50_u32.to_le_bytes());
        let mut size = vec![0; 40];
        size[4..8].copy_from_slice(&2_u32.to_le_bytes());
        size[8..12].copy_from_slice(&2_u32.to_le_bytes());
        let sound = [part(b"strh", &[b"auds".to_vec(), vec![0; 52]].concat()), part(b"strf", &[9; 16])].concat();
        let picture = [16, 16, 235, 235, 128, 128];
        let stream = [
            b"RIFF\xff\xff\xff\xffAVI LIST\0\0\0\0hdrl".to_vec(), part(b"strh", &header), part(b"strf", &size), sound,
            part(b"LIST", b"INFOodd"), vec![0], b"LIST\xff\xff\xff\xffmovi".to_vec(), part(b"00dc", &picture),
        ]
        .concat();
        let mut stream = stream.as_slice();
        let format = read_header(&mut stream).unwrap();
        assert_eq!(format, Format { width: 2, height: 2, rate: 25. });
        assert_eq!(read_chunk(&mut stream).unwrap(), Some((*b"00dc", Frame::length(2, 2))));
        assert_eq!(read_chunk(&mut std::io::empty()).unwrap(), None);
        assert!(read_header(&mut std::io::empty()).is_err());
    }

    #[test]
    fn hardware_gets_what_it_can_decode() {
        let film = "h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709/unknown/unknown, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 6073 kb/s, 30 fps";
        assert!(suits_hardware(film));
        assert!(suits_hardware("h264 (Main), yuvj420p(pc, progressive), 1280x720, 25 fps"));
        for (from, to) in [("h264", "hevc"), ("yuv420p", "yuv420p10le"), ("yuv420p", "yuv444p"), ("1920x1080", "640x480"), ("1920x1080", "3840x2160")] {
            assert!(!suits_hardware(&film.replacen(from, to, 1)), "{to}");
        }
        assert_eq!(read_colours("rawvideo (I420 / 0x30323449), yuv420p(pc, bt470bg/unknown/unknown, progressive), 1920x1080 [SAR 1:1]"), Colours::new("pc, bt470bg", 1080));
        assert_eq!(read_colours("rawvideo (I420 / 0x30323449), yuv420p, 640x360, q=2-31"), Colours::new("", 360));
    }

    #[test]
    fn files_and_the_network_stay_apart() {
        let arguments = |src: &str| {
            let command = command(&Node { src: src.into(), ..Default::default() }, 1.5, Some("fast"));
            command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
        };
        let (file, address) = (arguments("/data/-film.mp4"), arguments("https://example.org/film.m3u8"));
        assert!(file.contains("-ss 1.500 -c:v fast -protocol_whitelist file,crypto,data -i file:/data/-film.mp4"), "{file}");
        assert!(!address.contains("file"), "{address}");
    }
}
