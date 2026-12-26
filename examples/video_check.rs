//! Plays videos in the view of an app, and uses their controls like a person would. Needs ffmpeg with x264, and on macOS BlackHole 2ch:
//!   cargo run --example video_check -- <output folder> -NSAppSleepDisabled YES
//! Without the last two words, macOS slows the videos down as soon as another window covers this one.
#[path = "support/driver.rs"]
mod driver;
#[path = "support/mock.rs"]
mod mock;
#[path = "support/service.rs"]
mod service;
use driver::{act, after, down, play, shot, tap, until, up};
use rosebud::{AppNode, AppVideo, Apps, MainWindow, settings::Settings};
use slint::{ComponentHandle, Model};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

const APP: &str = "cinema";
const LOOPBACK: &str = "BlackHole 2ch";
/// Where the open app starts.
const PAGE: (f32, f32) = (76., 148.);

fn find(ui: &MainWindow, which: impl Fn(&AppNode) -> bool) -> AppNode {
    ui.global::<Apps>().get_screen().nodes.iter().find(which).expect("the app shows it")
}

fn press(ui: &MainWindow, id: &str) {
    let node = find(ui, |node| node.id == id && node.kind == "button");
    tap(ui, PAGE.0 + node.x + node.width / 2., PAGE.1 + node.y + node.height / 2.);
}

/// The video on the page, and its row.
fn video(ui: &MainWindow) -> (AppNode, AppVideo) {
    let node = find(ui, |node| node.kind == "video");
    let row = ui.global::<Apps>().get_videos().row_data(node.video as usize - 1).expect("it has a row");
    (node, row)
}

/// Taps so far from the left, or from the right if negative, in the bar at the bottom.
fn tap_bar(ui: &MainWindow, x: f32) {
    let (node, _) = video(ui);
    tap(ui, PAGE.0 + node.x + if x < 0. { node.width + x } else { x }, PAGE.1 + node.y + node.height - 30.);
}

fn says(ui: &MainWindow, text: &str) -> bool {
    ui.global::<Apps>().get_screen().nodes.iter().any(|node| node.text.contains(text))
}

fn ffmpeg(arguments: &[&str], file: &Path) {
    assert!(Command::new("ffmpeg").args(["-v", "error", "-y"]).args(arguments).arg(file).status().unwrap().success());
}

/// How many players run for this check.
fn players(data: &str) -> usize {
    let list = Command::new("ps").args(["-axo", "command"]).output().unwrap();
    String::from_utf8_lossy(&list.stdout).lines().filter(|line| line.starts_with("ffmpeg") && line.contains("avi pipe:1") && (line.contains(data) || line.contains("/live"))).count()
}

/// Serves a stream that never ends by itself, one for each request, until `broken`.
fn serve_live(broken: Arc<AtomicBool>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let broken = broken.clone();
            std::thread::spawn(move || {
                let _ = stream.read(&mut [0; 2048]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nConnection: close\r\n\r\n");
                let mut source = Command::new("ffmpeg")
                    .args(["-v", "error", "-re", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=15", "-c:v", "libx264", "-tune", "zerolatency", "-g", "15", "-pix_fmt", "yuv420p"])
                    .args(["-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "-frag_duration", "200000", "pipe:1"])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut bytes = [0; 4096];
                while let Ok(count @ 1..) = source.stdout.as_mut().unwrap().read(&mut bytes) {
                    if broken.swap(false, Relaxed) || stream.write_all(&bytes[..count]).is_err() {
                        break;
                    }
                }
                let _ = source.kill();
                let _ = source.wait();
            });
        }
    });
    port
}

fn main() {
    service::run_if_asked();
    let folder = driver::output_folder();
    let shot = |name| shot(&folder, name);
    let data = std::env::temp_dir().join(format!("rosebush-video-{}", std::process::id()));
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let mut settings = rosebush::settings::Settings::default();
    settings.voice.port = 16255;
    settings.sendspin.enabled = false;
    settings.remote.enabled = false;
    settings.voice.discoverable = false;
    settings.voice.wake_word = String::new();
    (settings.voice.microphone, settings.voice.speaker) = (LOOPBACK.into(), LOOPBACK.into());
    settings.save(&data.join("rosebush")).unwrap();
    let home = mock::Mock::start(0);
    Settings { home_assistant_url: home.url.clone(), home_assistant_token: mock::TOKEN.into(), return_after_minutes: 0, ..Default::default() }.save().unwrap();
    let broken = Arc::new(AtomicBool::new(false));
    let own = data.join("rosebush/apps/data").join(APP);
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("port"), serve_live(broken.clone()).to_string()).unwrap();
    std::fs::write(own.join("broken.mp4"), "not a film").unwrap();
    let film = ["-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=25", "-f", "lavfi", "-i", "sine=frequency=440:beep_factor=4", "-t", "24", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "aac"];
    ffmpeg(&film, &own.join("film.mp4"));

    let service = service::Service::start();
    let ui = rosebud::create().unwrap();
    let app = rosebud::app::App::start(&ui).unwrap();
    let status = |ui: &MainWindow| ui.global::<Apps>().get_items().iter().find(|entry| entry.id == APP).map(|entry| entry.status.to_string()).unwrap_or_default();
    let name = data.to_string_lossy().into_owned();
    let count = |wanted: usize| {
        let name = name.clone();
        until("the number of players", move |_| players(&name) == wanted)
    };
    let mark = Rc::new(std::cell::Cell::new((Instant::now(), 0_f32)));
    let (set, compared) = (mark.clone(), mark.clone());
    let sounds = Rc::new(std::cell::RefCell::new(None));
    let (recording, recorded) = (sounds.clone(), sounds.clone());
    let (heard, sound_file) = (folder.join("heard.wav"), folder.join("heard.wav"));
    let steps = vec![
        until("the connection", |ui| ui.global::<rosebud::Voice>().get_wake_words().row_count() > 1),
        act(|_| {
            let root = env!("CARGO_MANIFEST_DIR");
            let target = rosebush_protocol::apps::drop_folder(&rosebush_protocol::data_directory());
            assert!(Command::new("python3").arg(format!("{root}/scripts/pack_app.py")).arg(format!("{root}/examples/support/cinema")).arg(target).status().unwrap().success());
        }),
        until("the app", move |ui| status(ui) == "needs-review"),
        act(|ui| ui.global::<Apps>().invoke_command(APP.into(), "allow".into())),
        // A muted clip in a widget, over and over.
        until("the clip", |ui| ui.global::<Apps>().get_videos().iter().any(|video| video.playing && !video.loading && video.muted)),
        count(1),
        act(|ui| ui.global::<Apps>().invoke_open(APP.into())),
        until("the film", |ui| says(ui, "\"playing\"")),
        until("its length", |ui| (video(ui).1.length - 24.).abs() < 0.1),
        // Nobody sees the widget now.
        count(1),
        shot("video-01-film"),
        // It keeps time.
        act(move |ui| set.set((Instant::now(), video(ui).1.position))),
        act(move |_| {
            *recording.borrow_mut() = cfg!(target_os = "macos").then(|| Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "avfoundation", "-i", &format!(":{LOOPBACK}"), "-t", "2"]).arg(&heard).spawn().unwrap());
        }),
        after(4000, move |ui| {
            let (since, position) = compared.get();
            let (real, shown) = (since.elapsed().as_secs_f32(), video(ui).1.position - position);
            assert!((real - shown).abs() < 0.3, "{shown} seconds of the film in {real}");
            assert!(!video(ui).1.muted, "it is still heard");
            if let Some(mut recorder) = recorded.borrow_mut().take() {
                assert!(recorder.wait().unwrap().success());
                let sound = std::fs::read(&sound_file).unwrap();
                let loudest = sound[200..].chunks_exact(2).map(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs()).max().unwrap();
                assert!(loudest > 500, "nothing was heard: {loudest}");
            }
        }),
        // The controls have gone by themselves. A tap brings them back, and the button pauses.
        shot("video-02-without-controls"),
        act(|ui| { let (node, _) = video(ui); tap(ui, PAGE.0 + node.x + 400., PAGE.1 + node.y + 100.) }),
        act(|ui| tap_bar(ui, 32.)),
        until("a pause", |ui| says(ui, "\"paused\"") && !video(ui).1.playing),
        count(0),
        shot("video-03-paused"),
        // About the middle of the slider.
        act(|ui| {
            let (node, _) = video(ui);
            let (x, y) = (PAGE.0 + node.x + node.width / 2., PAGE.1 + node.y + node.height - 30.);
            down(ui, x, y);
            up(ui, x, y);
        }),
        until("another place", |ui| (10. ..16.).contains(&video(ui).1.position)),
        act(|ui| assert!(!video(ui).1.playing, "it is still paused")),
        act(|ui| tap_bar(ui, 32.)),
        until("it goes on", |ui| says(ui, "\"playing\"") && video(ui).1.position > 10.),
        act(|ui| tap_bar(ui, -86.)),
        until("silence", |ui| video(ui).1.muted && says(ui, "\"muted\": true")),
        act(|ui| tap_bar(ui, -86.)),
        until("sound", |ui| !video(ui).1.muted),
        act(|ui| tap_bar(ui, -30.)),
        until("the whole screen", |ui| ui.global::<Apps>().get_full_video() > 0),
        shot("video-04-full-screen"),
        act(|ui| tap(ui, 1024. - 30., 600. - 30.)),
        act(|ui| assert_eq!(ui.global::<Apps>().get_full_video(), 0)),
        // The app has its say too.
        act(|ui| press(ui, "pause")),
        until("a pause", |ui| !video(ui).1.playing),
        act(|ui| press(ui, "jump")),
        until("the place of the app", |ui| video(ui).1.position == 20.),
        act(|ui| tap_bar(ui, 32.)),
        until("the end", |ui| says(ui, "\"ended\"")),
        act(|ui| assert_eq!(video(ui).1.position, video(ui).1.length)),
        shot("video-05-ended"),
        act(|ui| tap_bar(ui, 32.)),
        until("from the beginning", |ui| says(ui, "\"playing\"") && video(ui).1.position < 5.),
        // Without controls, a tap belongs to the app.
        act(|ui| press(ui, "bare")),
        until("no controls", |ui| !video(ui).1.can_play),
        shot("video-06-bare"),
        act(|ui| { let (node, _) = video(ui); tap(ui, PAGE.0 + node.x + 400., PAGE.1 + node.y + 100.) }),
        until("the tap", |ui| says(ui, "tapped")),
        // A stream comes back when it breaks.
        act(|ui| press(ui, "live")),
        until("the stream", |ui| says(ui, "\"playing\"") && video(ui).1.live),
        shot("video-07-live"),
        act(move |_| broken.store(true, Relaxed)),
        until("it is gone", |ui| video(ui).1.loading),
        until("it is back", |ui| !video(ui).1.loading),
        act(|ui| press(ui, "broken")),
        until("a problem", |ui| says(ui, "\"failed\"")),
        count(0),
        shot("video-08-broken"),
        act(|ui| press(ui, "film")),
        until("the film", |ui| says(ui, "\"playing\"")),
        // Leaving the page ends it.
        act(|ui| ui.set_page(1)),
        count(0),
    ];
    play(&ui, steps);
    drop(app);
    service.end();
    std::fs::remove_dir_all(data).unwrap();
}
