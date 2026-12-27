//! The timers that someone set by voice, without Home Assistant. They are in `timers.json`, so that they outlast a restart.
use rosebush_protocol::write_private;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FILE: &str = "timers.json";
/// A timer that is later than this, because the device was off, does not ring any more. The app Alarm does the same.
const LATEST: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Timer {
    /// Such as "10 minutes".
    pub name: String,
    /// What the screen says when it rings.
    pub done: String,
    /// In milliseconds since 1970.
    end: i64,
    /// The same moment, unless the timer is from before a restart. Nobody can set this clock, so it goes first.
    #[serde(skip)]
    exact: Option<Instant>,
}

impl Timer {
    /// In milliseconds, and negative once it is over.
    fn left(&self, now: i64) -> i64 {
        match self.exact {
            Some(end) => match end.checked_duration_since(Instant::now()) {
                Some(left) => left.as_millis() as i64,
                None => -(end.elapsed().as_millis() as i64),
            },
            // A Raspberry Pi has the wrong time until it reaches the network, so this looks at the clock every time.
            None => self.end - now,
        }
    }
}

/// What to do about a timer that is over.
#[derive(Debug)]
pub enum Due {
    Ring(String),
    /// It ended too long ago. This is its name.
    Missed(String),
}

pub struct Timers {
    file: PathBuf,
    waiting: Vec<Timer>,
    /// Stays in the file until it has rung, or else a restart would silence it.
    ringing: Option<Timer>,
}

impl Timers {
    pub fn load(folder: &Path) -> Self {
        let file = folder.join(FILE);
        let waiting = match std::fs::read(&file) {
            Ok(saved) => serde_json::from_slice(&saved).map_err(|error| log::error!("Could not read the timers: {error}")).unwrap_or_default(),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::error!("Could not read the timers: {error}");
                }
                Vec::new()
            }
        };
        Self { file, waiting, ringing: None }
    }

    pub fn add(&mut self, length: Duration, name: String, done: String) {
        let end = now().saturating_add(length.as_millis() as i64);
        self.waiting.push(Timer { name, done, end, exact: Some(Instant::now() + length) });
        self.save();
    }

    /// Drops the one that would ring next.
    pub fn stop_next(&mut self) -> Option<Timer> {
        let now = now();
        let next = (0..self.waiting.len()).min_by_key(|index| self.waiting[*index].left(now))?;
        let timer = self.waiting.remove(next);
        self.save();
        Some(timer)
    }

    /// One that is over. If it is to ring, call `rang` afterwards.
    pub fn due(&mut self) -> Option<Due> {
        let now = now();
        let index = self.waiting.iter().position(|timer| timer.left(now) <= 0)?;
        let timer = self.waiting.remove(index);
        // One of this run is only late if another one or a conversation kept it waiting.
        if timer.exact.is_none() && timer.left(now) < -(LATEST.as_millis() as i64) {
            self.save();
            return Some(Due::Missed(timer.name));
        }
        let done = timer.done.clone();
        self.ringing = Some(timer);
        Some(Due::Ring(done))
    }

    /// Nothing rings any more.
    pub fn rang(&mut self) {
        if self.ringing.take().is_some() {
            self.save();
        }
    }

    fn save(&self) {
        let timers: Vec<_> = self.ringing.iter().chain(&self.waiting).collect();
        let saved = serde_json::to_vec_pretty(&timers).map_err(std::io::Error::other).and_then(|contents| write_private(&self.file, &contents));
        if let Err(error) = saved {
            log::error!("Could not save the timers: {error}");
        }
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rosebush-timers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn add(timers: &mut Timers, seconds: u64, name: &str) {
        timers.add(Duration::from_secs(seconds), name.into(), format!("{name} is done"));
    }

    #[test]
    fn timers_outlast_a_restart() {
        let folder = folder("restart");
        let mut timers = Timers::load(&folder);
        add(&mut timers, 3600, "long");
        add(&mut timers, 60, "short");
        add(&mut timers, 0, "over");

        // It rings again if the restart cuts it short, until it has rung.
        for _ in 0..2 {
            timers = Timers::load(&folder);
            assert!(matches!(timers.due(), Some(Due::Ring(done)) if done == "over is done"));
            assert!(timers.due().is_none());
        }
        timers.rang();
        timers = Timers::load(&folder);
        assert!(timers.due().is_none());

        let left = timers.waiting[0].left(now());
        assert!((3_590_000..=3_600_000).contains(&left), "{left}");
        assert_eq!(timers.stop_next().unwrap().name, "short");
        assert_eq!(Timers::load(&folder).stop_next().unwrap().name, "long");
        assert!(Timers::load(&folder).stop_next().is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn long_missed_timers_do_not_ring() {
        let folder = folder("missed");
        let late = |minutes: i64| serde_json::json!({"name": format!("{minutes}"), "done": "", "end": now() - minutes * 60_000});
        std::fs::write(folder.join(FILE), serde_json::json!([late(11), late(9)]).to_string()).unwrap();
        let mut timers = Timers::load(&folder);
        assert!(matches!(timers.due(), Some(Due::Missed(name)) if name == "11"));
        assert!(matches!(timers.due(), Some(Due::Ring(_))));
        assert_eq!(Timers::load(&folder).waiting.len(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_broken_file_does_no_harm() {
        let folder = folder("broken");
        std::fs::write(folder.join(FILE), "[{").unwrap();
        let mut timers = Timers::load(&folder);
        add(&mut timers, 60, "new");
        assert_eq!(Timers::load(&folder).waiting.len(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
