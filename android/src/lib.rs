//! Runs the display and its service in one Android app.
#![cfg(target_os = "android")]
use rosebud::{Keyboard, MainWindow, app::App};
use slint::android::AndroidApp;
use slint::android::android_activity::WindowManagerFlags;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Weak};
use std::cell::{Cell, RefCell};
use std::error::Error;
use std::path::Path;

/// The size that the screens are designed for.
const WIDTH: f32 = 1024.;
const HEIGHT: f32 = 600.;

thread_local! {
    static WINDOW: RefCell<Option<Weak<MainWindow>>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Err(error) = run(app) {
        println!("Rosebush could not run: {error}");
    }
    // The service and Slint cannot start a second time in one process.
    std::process::exit(0);
}

fn run(app: AndroidApp) -> Result<(), Box<dyn Error>> {
    let files = app.internal_data_path().ok_or("Android gave this app no folder")?;
    // SAFETY: nothing else in this process reads or writes the environment yet.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", &files);
        // Where the wake word finds TensorFlow Lite: beside this library in the package.
        std::env::set_var("MICRO_WAKEWORD_TFLITE_LIB", "libtensorflowlite_jni.so");
    }
    let folder = rosebush_protocol::data_directory();
    name_this_device(&folder)?;

    let resized = app.clone();
    let system_keyboard = Cell::new(true);
    slint::android::init_with_event_listener(app, move |_| {
        fit(&resized);
        choose_keyboard(&resized, &system_keyboard);
    })?;
    let _service = rosebush::Service::start(&folder)?;
    let ui = rosebud::create()?;
    WINDOW.set(Some(ui.as_weak()));
    let _app = App::start(&ui)?;
    ui.run()?;
    Ok(())
}

/// A name of its own, so that Home Assistant does not take the phone for the display at home.
fn name_this_device(folder: &Path) -> Result<(), Box<dyn Error>> {
    let path = folder.join("settings.json");
    if !path.exists() {
        // The service takes over the name under `voice` at its first start.
        let settings = serde_json::json!({"device_name": "Rosebush phone", "voice": {"name": "Rosebush phone"}});
        rosebush_protocol::write_private(&path, &serde_json::to_vec_pretty(&settings)?)?;
    }
    Ok(())
}

/// Keeps Android's keyboard away while Rosebush has its own.
fn choose_keyboard(app: &AndroidApp, system: &Cell<bool>) {
    let Some(ui) = WINDOW.with_borrow(|window| window.as_ref().and_then(Weak::upgrade)) else { return };
    let wanted = !ui.global::<Keyboard>().get_enabled();
    if system.replace(wanted) != wanted {
        // With this flag, a window gets no keyboard from the system.
        let (flag, none) = (WindowManagerFlags::ALT_FOCUSABLE_IM, WindowManagerFlags::empty());
        if wanted { app.set_window_flags(none, flag) } else { app.set_window_flags(flag, none) }
    }
}

/// Scales the design to the screen. Slint uses Android's density otherwise, which makes it far too large for a phone,
/// and goes back to that when the window or the configuration changes.
fn fit(app: &AndroidApp) {
    let Some(ui) = WINDOW.with_borrow(|window| window.as_ref().and_then(Weak::upgrade)) else { return };
    let Some(screen) = app.native_window() else { return };
    let (width, height) = (screen.width() as f32, screen.height() as f32);
    let scale_factor = (width / WIDTH).min(height / HEIGHT);
    let window = ui.window();
    if scale_factor > 0. && (window.scale_factor() - scale_factor).abs() > 0.001 {
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        window.dispatch_event(WindowEvent::Resized { size: slint::LogicalSize::new(width / scale_factor, height / scale_factor) });
    }
}
