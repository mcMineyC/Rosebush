//! Runs the programs of an app, and starts them again when they fail.
use rosebush_protocol::apps::{DaemonEntry, Manifest, platform};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// This many failures in a row are enough.
const MAX_FAILURES: u32 = 6;
/// Whoever ran this long gets a fresh start.
const STEADY: Duration = Duration::from_secs(120);
/// To save its work.
const FAREWELL: Duration = Duration::from_secs(3);
const MAX_LOG_LINE: u64 = 2000;

pub struct Surroundings<'a> {
    pub program: &'a Path,
    pub data: &'a Path,
    /// Files that all apps share.
    pub shared: &'a Path,
    pub socket: &'a Path,
    pub token: &'a str,
}

/// One program of an app.
pub struct Process {
    entry: DaemonEntry,
    child: Option<Child>,
    started: Instant,
    failures: u32,
    again_at: Option<Instant>,
}

impl Process {
    pub fn new(entry: DaemonEntry) -> Self {
        Self { entry, child: None, started: Instant::now(), failures: 0, again_at: Some(Instant::now()) }
    }

    /// Runs, or soon will again.
    pub fn is_running(&self) -> bool {
        self.child.is_some() || self.again_at.is_some()
    }

    pub fn has_crashed(&self) -> bool {
        self.failures >= MAX_FAILURES
    }

    /// Starts it when it is time, and notices when it ends.
    pub fn check(&mut self, manifest: &Manifest, surroundings: &Surroundings) {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return,
                Ok(Some(status)) => {
                    // It may have left others behind.
                    signal(child, libc::SIGKILL);
                    self.child = None;
                    if status.success() {
                        log::info!("{}: {} has finished", manifest.name, self.entry.name);
                    } else {
                        self.failed(manifest, &status.to_string());
                    }
                }
                Err(error) => log::error!("{}: {error}", manifest.name),
            }
        }
        if self.again_at.is_some_and(|at| Instant::now() >= at) {
            self.again_at = None;
            self.started = Instant::now();
            match self.start(manifest, surroundings) {
                Ok(child) => self.child = Some(child),
                Err(error) => self.failed(manifest, &error.to_string()),
            }
        }
    }

    fn failed(&mut self, manifest: &Manifest, why: &str) {
        self.failures = if self.started.elapsed() > STEADY { 1 } else { self.failures + 1 };
        log::error!("{}: {} has stopped: {why}", manifest.name, self.entry.name);
        if !self.has_crashed() {
            self.again_at = Some(Instant::now() + Duration::from_secs(1 << (self.failures - 1)));
        }
    }

    fn start(&self, manifest: &Manifest, surroundings: &Surroundings) -> std::io::Result<Child> {
        let command = self.entry.command(&platform()).ok_or_else(|| std::io::Error::other("it has no program for this computer"))?;
        // A program from the zip, or one that the system has, such as "python3".
        let own = surroundings.program.join(&command[0]);
        let mut process = if own.is_file() { Command::new(own) } else { Command::new(&command[0]) };
        std::fs::create_dir_all(surroundings.data)?;
        process.args(&command[1..]).current_dir(surroundings.program).env_clear();
        for name in ["PATH", "LANG", "LC_ALL", "TZ", "TMPDIR"] {
            if let Some(value) = std::env::var_os(name) {
                process.env(name, value);
            }
        }
        process
            .env("HOME", surroundings.data)
            .env("ROSEBUSH_APP", &manifest.id)
            .env("ROSEBUSH_DATA", surroundings.data)
            .env("ROSEBUSH_FILES", surroundings.shared)
            .env("ROSEBUSH_SOCKET", surroundings.socket)
            .env("ROSEBUSH_TOKEN", surroundings.token)
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // So that whatever it starts can be stopped with it.
            .process_group(0);
        let mut child = process.spawn()?;
        log::info!("Started {} {}: {}", manifest.name, manifest.version, self.entry.name);
        follow(&manifest.name, child.stdout.take(), log::Level::Info);
        follow(&manifest.name, child.stderr.take(), log::Level::Warn);
        Ok(child)
    }

    /// Asks it to end, and makes sure a little later.
    pub fn stop(&mut self) -> Option<thread::JoinHandle<()>> {
        self.again_at = None;
        self.failures = 0;
        let mut child = self.child.take()?;
        signal(&child, libc::SIGTERM);
        Some(thread::spawn(move || {
            let patience = Instant::now() + FAREWELL;
            while Instant::now() < patience && matches!(child.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(20));
            }
            signal(&child, libc::SIGKILL);
            let _ = child.wait();
        }))
    }
}

/// To the program and everything that it has started.
fn signal(child: &Child, signal: i32) {
    // SAFETY: a plain system call. The group has the number of its first process, which nobody else gets while the group lives.
    unsafe { libc::kill(-(child.id() as i32), signal) };
}

/// Puts what a program prints into the log.
fn follow(name: &str, output: Option<impl Read + Send + 'static>, level: log::Level) {
    let (name, Some(output)) = (name.to_owned(), output) else { return };
    thread::spawn(move || {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        // Longer lines arrive in pieces.
        while output.by_ref().take(MAX_LOG_LINE).read_until(b'\n', &mut line).is_ok_and(|length| length > 0) {
            log::log!(level, "{name}: {}", String::from_utf8_lossy(&line).trim_end());
            line.clear();
        }
    });
}
