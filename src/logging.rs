//! Logs to standard output (the journal on the Pi) and keeps the latest lines
//! for the Settings screen.
use log::LevelFilter;
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

const KEPT_LINES: usize = 200;

struct Logger {
    lines: Mutex<VecDeque<String>>,
}

static LOGGER: Logger = Logger { lines: Mutex::new(VecDeque::new()) };

impl Logger {
    fn keep(&self, line: String) {
        let mut lines = self.lines.lock().unwrap();
        lines.push_front(line);
        lines.truncate(KEPT_LINES);
    }
}

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        is_safe_target(metadata.target())
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {:<5} {}", crate::clock::now().format("%H:%M:%S"), record.level(), record.args());
        let _ = writeln!(std::io::stdout().lock(), "{line}");
        self.keep(line);
    }

    fn flush(&self) {
        let _ = std::io::stdout().flush();
    }
}

/// Only this crate logs. Network libraries can write tokens at their verbose levels.
fn is_safe_target(target: &str) -> bool {
    target.split("::").next() == Some("rosebud")
}

pub fn init(level: &str) {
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

/// Shows a line that rosebush has already written to its own log.
pub fn add(time: i64, level: &str, text: &str) {
    let time = crate::clock::at(chrono::DateTime::from_timestamp(time, 0).unwrap_or_default());
    LOGGER.keep(format!("{} {level:<5} {text}", time.format("%H:%M:%S")));
}

/// The latest lines, newest first.
pub fn lines() -> Vec<String> {
    LOGGER.lines.lock().unwrap().iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::is_safe_target;

    #[test]
    fn filters_network_transport_wire_logs() {
        for target in ["tungstenite::protocol", "reqwest::blocking", "hyper::client", "rustls::conn", "rosebud_other"] {
            assert!(!is_safe_target(target));
        }
        assert!(is_safe_target("rosebud::sync"));
    }
}
