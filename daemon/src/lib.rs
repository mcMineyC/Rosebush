//! Rosebush, the service behind the display (Rosebud). It owns the microphone, the speaker, the wake word,
//! the voice satellite with its timers and media player, the Sendspin player and the notification sound.
//! It works without the display, which connects through a unix socket.
mod logging;
mod artwork;
mod remote;
mod sendspin;
mod service;
pub mod settings;
mod upload;
mod voice;

pub use service::Service;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let _service = Service::start(&rosebush_protocol::data_directory())?;
    loop {
        std::thread::park();
    }
}
