//! A remote control for the music, in the protocol of the Music Player Daemon. Home Assistant's MPD
//! integration turns it into a complete media player: ESPHome's media player, which the voice
//! satellite has, knows no next, previous, position, shuffle or track. Only what that integration
//! needs is here. See https://mpd.readthedocs.io/en/stable/protocol.html.
use crate::Service;
use rosebush_protocol::{PlaybackCommand, PlaybackState, Repeat};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Result as IoResult, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const COMMANDS: [&str; 23] = [
    "add", "clear", "close", "commands", "currentsong", "idle", "listplaylists", "next", "noidle", "password", "pause", "ping", "play", "previous", "random", "readpicture", "repeat",
    "seekcur", "setvol", "single", "status", "stop", "binarylimit",
];
/// What works without the password.
const OPEN_COMMANDS: [&str; 5] = ["close", "commands", "noidle", "password", "ping"];
const MAX_CONNECTIONS: usize = 16;
const MAX_LINE: u64 = 8 * 1024;
/// Home Assistant connects anew each time and is done in a moment.
const PATIENCE: Duration = Duration::from_secs(60);
/// Slows down guessing.
const WRONG_PASSWORD_DELAY: Duration = Duration::from_secs(1);
/// Home Assistant asks for the state right after a command, and then not again for ten seconds.
const EFFECT_LIMIT: Duration = Duration::from_millis(1500);
const PICTURE_LIMIT: u64 = 8 * 1024 * 1024;
const PICTURE_TIMEOUT: Duration = Duration::from_secs(5);
const CHUNK: usize = 8 * 1024;

// The protocol's error numbers.
const WRONG_ARGUMENT: u8 = 2;
const WRONG_PASSWORD: u8 = 3;
const NO_PERMISSION: u8 = 4;
const UNKNOWN: u8 = 5;
const NOT_POSSIBLE: u8 = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub enabled: bool,
    pub port: u16,
    /// Made up once, then kept. Home Assistant sends it unencrypted.
    pub password: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self { enabled: true, port: 6600, password: uuid::Uuid::new_v4().simple().to_string() }
    }
}

/// A sound that Home Assistant plays here by its address, which comes before Sendspin.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnMusic {
    pub title: String,
    pub playing: bool,
}

/// Everything the remote control shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Music {
    pub own: Option<OwnMusic>,
    pub sendspin: PlaybackState,
    /// In percent.
    pub volume: u8,
}

impl Music {
    fn playing(&self) -> bool {
        self.own.as_ref().map_or(self.sendspin.playing, |own| own.playing)
    }

    fn has_track(&self) -> bool {
        self.own.is_some() || self.sendspin.has_track()
    }

    fn can(&self, command: PlaybackCommand) -> bool {
        if self.own.is_some() {
            return matches!(command, PlaybackCommand::Play | PlaybackCommand::Pause | PlaybackCommand::Stop);
        }
        // Some servers accept commands without saying which ones.
        self.sendspin.has_track() && self.sendspin.commands.is_empty() || self.sendspin.commands.iter().any(|name| name == command.name())
    }

    /// Changes with the track and its picture, because Home Assistant looks for a new picture only then.
    fn file(&self) -> String {
        let mut hasher = DefaultHasher::new();
        match &self.own {
            Some(own) => own.title.hash(&mut hasher),
            None => (&self.sendspin.title, &self.sendspin.artist, &self.sendspin.album, &self.sendspin.artwork).hash(&mut hasher),
        }
        format!("track-{:016x}", hasher.finish())
    }

    fn status(&self, now: i64) -> String {
        let state = match (self.playing(), self.has_track()) {
            (true, _) => "play",
            (false, true) => "pause",
            _ => "stop",
        };
        let (repeat, single) = (self.sendspin.repeat != Repeat::Off, self.sendspin.repeat == Repeat::One);
        let volume = if self.sendspin.muted { 0 } else { self.volume };
        let (repeat, single, random, songs) = (u8::from(repeat), u8::from(single), u8::from(self.sendspin.shuffle), u8::from(self.has_track()));
        let mut text = format!("volume: {volume}\nrepeat: {repeat}\nrandom: {random}\nsingle: {single}\nconsume: 0\nplaylist: 1\nplaylistlength: {songs}\nstate: {state}\n");
        if self.has_track() {
            text += "song: 0\nsongid: 1\n";
        }
        if self.own.is_none() && self.sendspin.has_track() {
            let (position, length) = (self.sendspin.position_at(now).max(0.), self.sendspin.length);
            text += &format!("elapsed: {position:.3}\n");
            if length > 0. {
                text += &format!("time: {}:{}\nduration: {length:.3}\n", position as u64, length as u64);
            }
        }
        text
    }

    fn song(&self) -> String {
        if !self.has_track() {
            return String::new();
        }
        let mut text = format!("file: {}\n", self.file());
        let mut add = |name: &str, value: &str| {
            // A line break would start another field.
            let value = value.replace(char::is_control, " ");
            if !value.trim().is_empty() {
                text += &format!("{name}: {}\n", value.trim());
            }
        };
        if let Some(own) = &self.own {
            add("Title", &own.title);
        } else {
            add("Title", &self.sendspin.title);
            add("Artist", &self.sendspin.artist);
            add("Album", &self.sendspin.album);
            if self.sendspin.length > 0. {
                add("Time", &(self.sendspin.length as u64).to_string());
            }
        }
        text + "Pos: 0\nId: 1\n"
    }
}

/// Listens until the program ends.
pub fn start(service: Arc<Service>, settings: RemoteSettings) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", settings.port)).map_err(|error| format!("Could not listen for the media controls on port {}: {error}", settings.port))?;
    log::info!("Media controls are ready on port {}", settings.port);
    let password: Arc<str> = settings.password.into();
    let connected = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_secs(1));
                continue;
            };
            if connected.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                connected.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let (service, password, connected) = (service.clone(), password.clone(), connected.clone());
            thread::spawn(move || {
                let mut client = Client { service, password, allowed: false, address: None, repeat: None, picture: None };
                if let Err(error) = client.serve(&stream) {
                    log::debug!("Media controls: {error}");
                }
                connected.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok(())
}

/// The protocol's error number and what to say.
type Refusal = (u8, String);

struct Client {
    service: Arc<Service>,
    password: Arc<str>,
    allowed: bool,
    /// Added, but not played yet.
    address: Option<String>,
    /// What this client last asked for; the server may not have confirmed it yet.
    repeat: Option<Repeat>,
    /// The picture that it is reading piece by piece, with its track.
    picture: Option<(String, Option<Picture>)>,
}

struct Picture {
    kind: String,
    data: Vec<u8>,
}

impl Client {
    fn serve(&mut self, stream: &TcpStream) -> IoResult<()> {
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let _ = stream.set_nodelay(true);
        let (mut reader, mut writer) = (BufReader::new(stream), stream);
        writer.write_all(b"OK MPD 0.23.5\n")?;
        loop {
            let mut line = String::new();
            reader.by_ref().take(MAX_LINE).read_line(&mut line)?;
            if !line.ends_with('\n') {
                return Ok(());
            }
            let words = split(line.trim());
            let (command, arguments) = words.split_first().map_or(("", &[][..]), |(command, rest)| (command.as_str(), rest));
            let answer = match command {
                "close" => return Ok(()),
                // It answers when something changes or at `noidle`. Clients only keep the connection open with it.
                "idle" if self.allowed => continue,
                _ if !COMMANDS.contains(&command) => Err((UNKNOWN, format!("unknown command \"{}\"", command.replace(char::is_control, " ")))),
                _ if !self.allowed && !OPEN_COMMANDS.contains(&command) => Err((NO_PERMISSION, format!("you don't have permission for \"{command}\""))),
                _ => self.answer(command, arguments),
            };
            match answer {
                Ok(mut answer) => {
                    answer.extend(b"OK\n");
                    writer.write_all(&answer)?;
                }
                Err((number, reason)) => {
                    if number == WRONG_PASSWORD {
                        thread::sleep(WRONG_PASSWORD_DELAY);
                    }
                    let command = if number == UNKNOWN { "" } else { command };
                    writer.write_all(format!("ACK [{number}@0] {{{command}}} {reason}\n").as_bytes())?;
                }
            }
        }
    }

    fn answer(&mut self, command: &str, arguments: &[String]) -> Result<Vec<u8>, Refusal> {
        let argument = arguments.first().map(String::as_str);
        let number = || argument.and_then(|text| text.parse::<f32>().ok()).filter(|number| number.is_finite()).ok_or((WRONG_ARGUMENT, "a number is missing".to_owned()));
        let music = self.service.music();
        match command {
            "password" => {
                if argument != Some(&*self.password) {
                    return Err((WRONG_PASSWORD, "incorrect password".into()));
                }
                self.allowed = true;
            }
            "commands" => return Ok(COMMANDS.iter().map(|command| format!("command: {command}\n")).collect::<String>().into()),
            "status" => return Ok(music.status(chrono::Utc::now().timestamp_millis()).into()),
            "currentsong" => return Ok(music.song().into()),
            "readpicture" => return self.read_picture(&music, argument.unwrap_or_default(), arguments.get(1).and_then(|offset| offset.parse().ok()).unwrap_or(0)),
            "add" => self.address = Some(argument.ok_or((WRONG_ARGUMENT, "an address is missing".to_owned()))?.to_owned()),
            "clear" => {
                self.address = None;
                if music.has_track() {
                    self.control(&music, PlaybackCommand::Stop)?;
                }
            }
            "play" => match self.address.take() {
                Some(address) => {
                    if !self.service.play_address(address) {
                        return Err((NOT_POSSIBLE, "voice is off on this display".into()));
                    }
                    self.wait(&music, |music| music.own.as_ref().is_some_and(|own| own.playing));
                }
                None if music.playing() => {}
                None => self.control(&music, PlaybackCommand::Play)?,
            },
            "pause" => {
                // Without an argument it switches.
                let pause = argument.map_or(music.playing(), |argument| argument != "0");
                if pause == music.playing() {
                    self.control(&music, if pause { PlaybackCommand::Pause } else { PlaybackCommand::Play })?;
                }
            }
            "stop" if music.has_track() => self.control(&music, PlaybackCommand::Stop)?,
            "next" => self.control(&music, PlaybackCommand::Next)?,
            "previous" => self.control(&music, PlaybackCommand::Previous)?,
            "seekcur" => self.control(&music, PlaybackCommand::Seek(number()?))?,
            "setvol" => self.service.choose_media_volume(number()?.clamp(0., 100.) as u8),
            "random" => {
                let shuffle = number()? != 0.;
                if shuffle != music.sendspin.shuffle {
                    self.control(&music, PlaybackCommand::Shuffle(shuffle))?;
                }
            }
            "repeat" | "single" => {
                let old = self.repeat.unwrap_or(music.sendspin.repeat);
                let new = match (command, number()? != 0., old) {
                    ("repeat", true, Repeat::Off) => Repeat::All,
                    ("repeat", false, _) => Repeat::Off,
                    ("single", true, _) => Repeat::One,
                    ("single", false, Repeat::One) => Repeat::All,
                    _ => old,
                };
                if new != old {
                    self.control(&music, PlaybackCommand::Repeat(new))?;
                    self.repeat = Some(new);
                }
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn control(&self, before: &Music, command: PlaybackCommand) -> Result<(), Refusal> {
        if !before.can(command) {
            return Err((NOT_POSSIBLE, if before.has_track() { "the source of this music does not offer that" } else { "nothing plays" }.into()));
        }
        self.service.control_music(command);
        self.wait(before, |music| match command {
            PlaybackCommand::Play => music.playing(),
            PlaybackCommand::Pause | PlaybackCommand::Stop => !music.playing(),
            PlaybackCommand::Next | PlaybackCommand::Previous => music.file() != before.file(),
            PlaybackCommand::Seek(_) => music.sendspin.position != before.sendspin.position,
            PlaybackCommand::Repeat(repeat) => music.sendspin.repeat == repeat,
            PlaybackCommand::Shuffle(shuffle) => music.sendspin.shuffle == shuffle,
        });
        Ok(())
    }

    /// Waits a moment until a command has had its effect.
    fn wait(&self, before: &Music, done: impl Fn(&Music) -> bool) {
        let patience = Instant::now() + EFFECT_LIMIT;
        while Instant::now() < patience {
            let music = self.service.music();
            if music != *before && done(&music) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn read_picture(&mut self, music: &Music, file: &str, offset: usize) -> Result<Vec<u8>, Refusal> {
        if self.picture.as_ref().is_none_or(|(old, _)| old != file) {
            let address = Some(&music.sendspin.artwork).filter(|address| file == music.file() && music.own.is_none() && !address.is_empty());
            let picture = address.and_then(|address| fetch_picture(address).map_err(|error| log::debug!("No picture for this track: {error}")).ok());
            self.picture = Some((file.to_owned(), picture));
        }
        let Some((_, Some(picture))) = &self.picture else { return Ok(Vec::new()) };
        let rest = picture.data.get(offset..).ok_or((WRONG_ARGUMENT, "bad file offset".to_owned()))?;
        let chunk = &rest[..rest.len().min(CHUNK)];
        let mut answer = format!("size: {}\ntype: {}\nbinary: {}\n", picture.data.len(), picture.kind, chunk.len()).into_bytes();
        answer.extend(chunk);
        answer.push(b'\n');
        Ok(answer)
    }
}

fn fetch_picture(address: &str) -> Result<Picture, String> {
    if !(address.starts_with("http://") || address.starts_with("https://")) {
        return Err("not a web address".into());
    }
    let client = reqwest::blocking::Client::builder().timeout(PICTURE_TIMEOUT).build();
    let response = client.and_then(|client| client.get(address).send()).and_then(reqwest::blocking::Response::error_for_status).map_err(rosebush_protocol::describe)?;
    let kind = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|kind| kind.to_str().ok()).unwrap_or_default().to_owned();
    if !kind.starts_with("image/") {
        return Err(format!("this is {kind}, not a picture"));
    }
    let mut data = Vec::new();
    response.take(PICTURE_LIMIT + 1).read_to_end(&mut data).map_err(|error| error.to_string())?;
    if data.is_empty() || data.len() as u64 > PICTURE_LIMIT {
        return Err("empty or too large".into());
    }
    Ok(Picture { kind, data })
}

/// Splits a line into words. Quotes keep spaces, and a backslash inside them keeps the next character.
fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut characters = line.chars().peekable();
    loop {
        while characters.next_if(|character| character.is_whitespace()).is_some() {}
        let Some(first) = characters.next() else { return words };
        let mut word = String::new();
        if first == '"' {
            while let Some(character) = characters.next() {
                match character {
                    '"' => break,
                    '\\' => word.extend(characters.next()),
                    character => word.push(character),
                }
            }
        } else {
            word.push(first);
            while let Some(character) = characters.next_if(|character| !character.is_whitespace()) {
                word.push(character);
            }
        }
        words.push(word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn music() -> Music {
        let sendspin = PlaybackState { playing: true, title: "A\nstate: stop".into(), position: 5., speed: 1., measured: 1000, length: 60., commands: vec!["next".into()], ..Default::default() };
        Music { own: None, sendspin, volume: 40 }
    }

    #[test]
    fn words_may_be_quoted() {
        assert_eq!(split(r#"add "a \"b\" \\ c" 2"#), ["add", r#"a "b" \ c"#, "2"]);
        assert_eq!(split(r#"password """#), ["password", ""]);
        assert!(split("  ").is_empty());
    }

    #[test]
    fn a_title_cannot_add_fields() {
        let song = music().song();
        assert!(song.contains("Title: A state: stop\n"), "{song}");
        assert!(song.contains("\nTime: 60\n"), "{song}");
    }

    #[test]
    fn status_follows_the_music() {
        let mut music = music();
        let status = music.status(3000);
        for line in ["volume: 40", "state: play", "elapsed: 7.000", "time: 7:60", "random: 0"] {
            assert!(status.lines().any(|other| other == line), "{line} in {status}");
        }
        assert!(music.can(PlaybackCommand::Next) && !music.can(PlaybackCommand::Shuffle(true)));
        music.own = Some(OwnMusic { title: "bell.mp3".into(), playing: false });
        assert!(music.status(3000).contains("state: pause\n"));
        assert!(!music.can(PlaybackCommand::Next) && music.can(PlaybackCommand::Play));
        music.own = None;
        music.sendspin.commands.clear();
        assert!(music.can(PlaybackCommand::Shuffle(true)), "nobody said that it cannot");
        let nothing = Music { own: None, sendspin: PlaybackState::default(), volume: 40 };
        assert!(nothing.status(0).contains("state: stop\n"));
        assert_eq!(nothing.song(), "");
        assert!(!nothing.can(PlaybackCommand::Play));
    }
}
