//! Plays a list of steps against a real window: touches, checks and pictures.
use i_slint_core::input::TouchPhase;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use rosebud::MainWindow;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString, Timer};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub enum Step {
    /// Wait this many milliseconds, then run.
    After(u64, Box<dyn Fn(&MainWindow)>),
    /// Wait until this holds. Fails after 10 seconds.
    Until(&'static str, Box<dyn Fn(&MainWindow) -> bool>),
}

pub fn act(run: impl Fn(&MainWindow) + 'static) -> Step {
    Step::After(150, Box::new(run))
}
pub fn after(milliseconds: u64, run: impl Fn(&MainWindow) + 'static) -> Step {
    Step::After(milliseconds, Box::new(run))
}
#[allow(dead_code)]
pub fn until(what: &'static str, holds: impl Fn(&MainWindow) -> bool + 'static) -> Step {
    Step::Until(what, Box::new(holds))
}

fn at(x: f32, y: f32) -> LogicalPosition {
    LogicalPosition::new(x, y)
}
pub fn down(ui: &MainWindow, x: f32, y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(x, y) });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(x, y), button: PointerEventButton::Left });
}
#[allow(dead_code)]
pub fn mv(ui: &MainWindow, x: f32, y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(x, y) });
}
pub fn up(ui: &MainWindow, x: f32, y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(x, y), button: PointerEventButton::Left });
    ui.window().dispatch_event(WindowEvent::PointerExited);
}
pub fn tap(ui: &MainWindow, x: f32, y: f32) {
    down(ui, x, y);
    up(ui, x, y);
}
/// Drags the settings to their end. They take a moment to stand still.
#[allow(dead_code)]
pub fn to_the_end() -> Step {
    act(|ui| {
        down(ui, 990., 560.);
        for y in [500., 400., 300., 200., 100., 50.] {
            mv(ui, 990., y);
        }
        up(ui, 990., 50.);
    })
}
#[allow(dead_code)]
pub fn type_text(ui: &MainWindow, text: &str) {
    for letter in text.chars() {
        let text = SharedString::from(letter);
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// One of several fingers, as the display's own touch screen reports it.
#[allow(dead_code)]
pub fn finger(ui: &MainWindow, id: i32, phase: TouchPhase, x: f32, y: f32) {
    let touch = InternalEvent::Touch { id, position: LogicalPoint::new(x, y), phase, event_time: None, history: Default::default() };
    ui.window().dispatch_event(WindowEvent::internal(touch));
}
/// Two fingers move along the same line, up and down, from one pair of heights to another.
#[allow(dead_code)]
pub fn pinch(ui: &MainWindow, x: f32, from: (f32, f32), to: (f32, f32)) {
    finger(ui, 0, TouchPhase::Started, x, from.0);
    finger(ui, 1, TouchPhase::Started, x, from.1);
    for step in 1..=60 {
        let part = step as f32 / 60.;
        finger(ui, 0, TouchPhase::Moved, x, from.0 + (to.0 - from.0) * part);
        finger(ui, 1, TouchPhase::Moved, x, from.1 + (to.1 - from.1) * part);
    }
    finger(ui, 1, TouchPhase::Ended, x, to.1);
    finger(ui, 0, TouchPhase::Ended, x, to.0);
}

/// The folder from the command line, created if needed.
pub fn output_folder() -> PathBuf {
    let folder = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "screenshots".into()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

pub fn shot(folder: &Path, name: &str) -> Step {
    let file = folder.join(format!("{name}.png"));
    after(900, move |ui| {
        let picture = ui.window().take_snapshot().unwrap();
        image::save_buffer(&file, picture.as_bytes(), picture.width(), picture.height(), image::ColorType::Rgba8).unwrap();
    })
}

pub fn play(ui: &MainWindow, steps: Vec<Step>) {
    fn arm(steps: Rc<Vec<Step>>, index: usize, since: Instant, ui: slint::Weak<MainWindow>) {
        let wait = match steps.get(index) {
            Some(Step::After(milliseconds, _)) => *milliseconds,
            Some(Step::Until(..)) => 50,
            None => {
                println!("all checks passed");
                return slint::quit_event_loop().unwrap();
            }
        };
        Timer::single_shot(Duration::from_millis(wait), move || {
            let window = ui.upgrade().unwrap();
            let next = match &steps[index] {
                Step::After(_, run) => {
                    run(&window);
                    index + 1
                }
                Step::Until(what, holds) if !holds(&window) => {
                    assert!(since.elapsed() < Duration::from_secs(10), "timed out: {what}");
                    index
                }
                Step::Until(..) => index + 1,
            };
            let since = if next == index { since } else { Instant::now() };
            arm(steps, next, since, ui);
        });
    }
    ui.set_window_title("AUTOMATED TEST - do not type or click here".into());
    ui.show().unwrap();
    arm(Rc::new(steps), 0, Instant::now(), ui.as_weak());
    slint::run_event_loop().unwrap();
}

/// Packs an app from this repository into a folder, built for this computer. Needs Go.
#[allow(dead_code)]
pub fn pack(app: &str, target: &Path) {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let pack = std::process::Command::new("go").args(["run", "./tools/pack", "-platforms", &platform, app]).arg(target).current_dir(env!("CARGO_MANIFEST_DIR")).status();
    assert!(pack.expect("this needs Go").success());
}
