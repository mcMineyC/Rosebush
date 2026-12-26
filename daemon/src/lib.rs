//! Rosebush, the service behind the display (Rosebud). It owns the microphone, the speaker, the wake word,
//! the voice satellite with its timers and media player, the Sendspin player and the notification sound.
//! It works without the display, which connects through a unix socket.
mod apps;
mod logging;
mod artwork;
mod film;
mod relocate;
mod remote;
mod sendspin;
mod service;
pub mod settings;
mod upload;
mod voice;

pub use service::Service;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Before any thread starts, so that all of them leave these signals to the one that waits below.
    // SAFETY: plain calls on a set of signals that lives here.
    let signals = unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGTERM);
        libc::sigaddset(&mut signals, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
        signals
    };
    let service = Service::start_in(&rosebush_protocol::find_data_directory()?, &rosebush_protocol::home_directory())?;
    let mut signal = 0;
    // SAFETY: as above.
    unsafe { libc::sigwait(&signals, &mut signal) };
    // The programs of the apps would go on without this.
    service.stop_apps();
    Ok(())
}
