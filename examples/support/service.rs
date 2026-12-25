//! Runs `rosebush` as a process of its own, like on a real display.
use std::process::{Child, Command};

const ASKED: &str = "--service";

pub struct Service(Child);

impl Service {
    /// It inherits `XDG_DATA_HOME`, so set that first.
    pub fn start() -> Self {
        Self(Command::new(std::env::current_exe().unwrap()).arg(ASKED).spawn().unwrap())
    }
}

#[allow(dead_code)]
impl Service {
    /// Ends it the way systemd does.
    pub fn end(mut self) {
        assert!(Command::new("kill").arg(self.0.id().to_string()).status().unwrap().success());
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The service is this same program with another argument. Call this first in `main`.
pub fn run_if_asked() {
    if std::env::args().nth(1).as_deref() == Some(ASKED) {
        rosebush::run().unwrap();
        std::process::exit(0);
    }
}
