pub mod app;
pub mod apps;
pub mod clock;
pub mod companion;
pub mod daemon;
mod embed;
mod files;
mod frames;
pub mod home_assistant;
pub mod icons;
mod layout;
pub mod logging;
pub mod model;
pub mod notifications;
pub mod planner;
pub mod presets;
mod qr;
pub mod settings;
pub mod sync;
pub mod theme;
mod video;
mod visibility;

slint::include_modules!();

/// Builds the window with its sample data and nothing connected, for tests and previews.
pub fn create() -> Result<MainWindow, slint::PlatformError> {
    MainWindow::new()
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let ui = create()?;
    let _app = app::App::start(&ui)?;
    ui.run()?;
    Ok(())
}
