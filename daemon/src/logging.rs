//! Logs to standard output (the journal on the Pi) and to the display's Settings screen.
use log::LevelFilter;
use rosebush_protocol::Event;
use std::io::Write;
use std::sync::{Mutex, mpsc};

struct Logger {
    display: Mutex<Option<mpsc::Sender<Event>>>,
}

static LOGGER: Logger = Logger { display: Mutex::new(None) };

impl log::Log for Logger {
    /// Only this crate logs. Network libraries can write tokens at their verbose levels.
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().split("::").next() == Some("rosebush")
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let (now, level, text) = (chrono::Local::now(), record.level().to_string(), record.args().to_string());
        let _ = writeln!(std::io::stdout().lock(), "{} {level:<5} {text}", now.format("%H:%M:%S"));
        if let Some(display) = &*self.display.lock().unwrap() {
            let _ = display.send(Event::Log { time: now.timestamp(), level, text });
        }
    }

    fn flush(&self) {
        let _ = std::io::stdout().flush();
    }
}

/// Every line also goes to `display`, which must not log itself.
pub fn init(level: &str, display: mpsc::Sender<Event>) {
    *LOGGER.display.lock().unwrap() = Some(display);
    // A second call only changes the level.
    let _ = log::set_logger(&LOGGER);
    set_level(level);
}

pub fn set_level(level: &str) {
    log::set_max_level(match level {
        "verbose" => LevelFilter::Trace,
        "error" => LevelFilter::Error,
        _ => LevelFilter::Info,
    });
}
