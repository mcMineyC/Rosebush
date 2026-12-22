//! The connection to `rosebush`, which runs the sound, the voice and the notification receiver.
//! It comes back by itself when the service restarts.
use crate::{Backend, MainWindow};
use rosebush_protocol::{Event, Request, ServiceSettings, data_directory, from_line, socket_path, to_line};
use slint::ComponentHandle;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

const RETRY: Duration = Duration::from_secs(1);
/// A stuck service must not freeze the screen for longer.
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

pub enum Message {
    Connected,
    Event(Event),
    Disconnected,
}

#[derive(Default)]
struct Link {
    stream: Option<UnixStream>,
    closed: bool,
}

/// Dropping this closes the connection.
pub struct Daemon {
    link: Arc<Mutex<Link>>,
    messages: mpsc::Receiver<Message>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let mut link = self.link.lock().unwrap();
        link.closed = true;
        if let Some(stream) = link.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Daemon {
    /// Calls `Backend.daemon-spoke` in the window's thread when there is something to `receive`.
    pub fn start(window: slint::Weak<MainWindow>) -> Self {
        let (sender, messages) = mpsc::channel();
        let link = Arc::new(Mutex::new(Link::default()));
        let daemon = Self { link: link.clone(), messages };
        let tell = move |message| {
            let _ = sender.send(message);
            let _ = window.upgrade_in_event_loop(|ui| ui.global::<Backend>().invoke_daemon_spoke());
        };
        thread::spawn(move || {
            let path = socket_path(&data_directory());
            let mut missing = false;
            loop {
                let connected = UnixStream::connect(&path).and_then(|stream| {
                    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
                    Ok((stream.try_clone()?, stream))
                });
                match connected {
                    Ok((reader, writer)) => {
                        {
                            let mut link = link.lock().unwrap();
                            if link.closed {
                                return;
                            }
                            link.stream = Some(writer);
                        }
                        log::info!("Connected to rosebush");
                        missing = false;
                        tell(Message::Connected);
                        for line in BufReader::new(reader).lines().map_while(Result::ok) {
                            match from_line(&line) {
                                Ok(event) => tell(Message::Event(event)),
                                Err(error) => log::warn!("rosebush sent something unknown: {error}"),
                            }
                        }
                        link.lock().unwrap().stream = None;
                        tell(Message::Disconnected);
                    }
                    Err(error) if !missing => {
                        missing = true;
                        log::warn!("No sound, voice or notifications until rosebush runs: {error}");
                    }
                    Err(_) => {}
                }
                if link.lock().unwrap().closed {
                    return;
                }
                thread::sleep(RETRY);
            }
        });
        daemon
    }

    pub fn receive(&self) -> Option<Message> {
        self.messages.try_recv().ok()
    }

    /// Returns whether the service got it.
    pub fn send(&self, request: &Request) -> bool {
        let mut link = self.link.lock().unwrap();
        let Some(stream) = &mut link.stream else { return false };
        let sent = stream.write_all(to_line(request).as_bytes()).is_ok();
        if !sent {
            // Half a line may have arrived. Start over with a new connection.
            let _ = stream.shutdown(Shutdown::Both);
        }
        sent
    }
}

/// Asks a running service for its settings, for use outside the window.
pub fn settings() -> Option<ServiceSettings> {
    let stream = UnixStream::connect(socket_path(&data_directory())).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    match from_line(&line).ok()? {
        Event::Settings(settings) => Some(settings),
        _ => None,
    }
}
