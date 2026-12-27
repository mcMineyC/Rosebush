//! Real programs, real zip files and a real service, without sound.
use super::package::tests::{pack, temporary};
use super::*;
use crate::settings::Settings;
use rosebush_protocol::apps::drop_folder;
use crate::commands::Order;
use rosebush_protocol::{Event, Request, Screen, from_line};

const SDK: &str = include_str!("../../../sdk/python/rosebush.py");
const PROGRAM: &str = r#"
import os, sys, rosebush
app = rosebush.App()

def refused(kind, **data):
    try:
        app.ask(kind, **data)
    except rosebush.Refused as error:
        return str(error)
    return ""

@app.on("input")
def used(event):
    if event["id"] == "ask":
        app.show(rosebush.text(app.dialog("Sure?", buttons=["No", "Yes"])))
    elif event["id"] == "crash":
        os._exit(3)
    elif event["id"] == "limits":
        app.show(rosebush.column(
            rosebush.text(refused("call-service", domain="light", service="turn_on")),
            rosebush.text(refused("nonsense")),
            rosebush.text(refused("show", root={"type": "image", "src": "../../../daemon.json"})),
            rosebush.text(refused("set-state", entity="mode", state="Loud")),
            rosebush.text(os.environ["HOME"]),
            rosebush.text(refused("show", root={"type": "image", "src": os.path.join(rosebush.FILES, "shared.png")})),
            rosebush.text(refused("set-voice-commands", sentences="[Dim]\ndim it")),
        ))

@app.on("entity-command")
def command(event):
    app.set_state(event["entity"], event["value"])

app.set_entities(rosebush.entity("select", "mode", "Mode", options=["Quiet", "Bright"], state="Quiet"))
app.set_properties("State", level=0.5)
app.show(rosebush.column(rosebush.button("ask", "Ask"), rosebush.image("icon.png"), rosebush.video("film", "icon.png", ("play", "sound")), rosebush.video("live", "https://example.org/a.m3u8")))
app.run()
"#;

fn manifest(version: &str, permissions: &str) -> String {
    format!(r#"{{"id": "dev.example.test", "name": "Test", "version": "{version}", "api": 1, "icon": "icon.png", "permissions": {permissions},
        "daemons": [{{"name": "main", "run": {{"any": ["python3", "main.py"]}}}}]}}"#)
}

struct Display(BufReader<UnixStream>);

impl Display {
    fn connect(folder: &Path) -> Self {
        let stream = UnixStream::connect(rosebush_protocol::socket_path(folder)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        Self(BufReader::new(stream))
    }

    fn wait_for<T>(&mut self, what: &str, wanted: impl Fn(Event) -> Option<T>) -> T {
        loop {
            let mut line = String::new();
            let read = self.0.read_line(&mut line).unwrap_or_else(|error| panic!("{what}: {error}"));
            assert!(read > 0, "the service hung up");
            if let Some(found) = wanted(from_line(&line).unwrap()) {
                return found;
            }
        }
    }

    fn wait_for_status(&mut self, status: AppStatus) -> AppInfo {
        self.wait_for(&format!("{status:?}"), |event| if let Event::Apps { apps } = event { apps.into_iter().find(|app| app.status == status) } else { None })
    }

    fn wait_for_view(&mut self) -> Node {
        self.wait_for("a view", |event| if let Event::AppView { root: Some(root), .. } = event { Some(root) } else { None })
    }

    fn command(&self, command: AppCommand) {
        self.0.get_ref().write_all(to_line(&Request::App { app: "dev.example.test".into(), command }).as_bytes()).unwrap();
    }

    fn input(&self, id: &str) {
        self.command(AppCommand::Input { view: "main".into(), id: id.into(), value: Value::Null });
    }
}

#[test]
fn an_app_lives_its_whole_life() {
    let folder = temporary("apps");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled) = (false, false, false);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let drop = |version: &str, permissions: &str| {
        let partial = folder.join("partial");
        pack(&partial, &[("manifest.json", &manifest(version, permissions)), ("main.py", PROGRAM), ("rosebush.py", SDK), ("icon.png", "x")]);
        fs::rename(partial, drop_folder(&folder).join(format!("test-{version}.zip"))).unwrap();
    };

    // It runs only after someone has agreed.
    drop("1.0", r#"["entities"]"#);
    let app = display.wait_for_status(AppStatus::NeedsReview);
    assert_eq!((app.version.as_str(), app.permissions.as_slice()), ("1.0", [Permission::Entities].as_slice()));
    assert!(app.icon.ends_with("icon.png") && folder.join("apps/archive/dev.example.test-1.0.zip").exists());
    display.command(AppCommand::Allow);
    display.wait_for_status(AppStatus::Running);
    let values = display.wait_for("properties", |event| if let Event::AppProperties { global, values, .. } = event { (global == "State").then_some(values) } else { None });
    assert_eq!(values["level"], 0.5);
    let view = display.wait_for_view();
    assert_eq!(view.children[0].text, "Ask");
    assert!(view.children[1].src.starts_with('/'), "pictures get their whole path");
    let film = &view.children[2];
    assert!(film.src.starts_with('/') && film.muted && film.controls == [Control::Play], "it may not be heard");
    assert_eq!(view.children[3].src, "https://example.org/a.m3u8");

    // A display that connects later sees the same.
    assert_eq!(Display::connect(&folder).wait_for_view(), view);

    // Asking and answering.
    display.input("ask");
    let dialog = display.wait_for("a dialog", |event| if let Event::AppDialog { dialog, .. } = event { Some(dialog) } else { None });
    assert_eq!(dialog.buttons, ["No", "Yes"]);
    display.command(AppCommand::Answer { dialog: dialog.id, button: "Yes".into(), text: String::new() });
    assert_eq!(display.wait_for_view().text, "Yes");

    // It gets no further than its manifest says.
    fs::write(folder.join("files/shared.png"), "x").unwrap();
    display.input("limits");
    let said: Vec<_> = display.wait_for_view().children.into_iter().map(|child| child.text).collect();
    assert!(said[0].contains("permission \"home\""), "{said:?}");
    assert!(said[1].contains("Could not understand"), "{said:?}");
    assert!(said[2].contains("no picture"), "{said:?}");
    assert!(said[3].contains("not a state"), "{said:?}");
    assert!(said[4].ends_with("apps/data/dev.example.test"), "{said:?}");
    assert_eq!(said[5], "", "shared files are for everyone");
    assert!(said[6].contains("permission \"voice-commands\""), "{said:?}");

    // Home Assistant changes an entity, and the app confirms.
    let entity = service_entities(&service);
    assert_eq!((entity[0].name.as_str(), &entity[0].entity.state), ("Test Mode", &json!("Quiet")));
    service.command_entity(entity[0].key, json!("Bright"));
    until("the new state", || service_entities(&service)[0].entity.state == "Bright");

    // It comes back after a crash.
    display.input("crash");
    display.wait_for("the empty screen", |event| matches!(event, Event::AppView { root: None, .. }).then_some(()));
    assert_eq!(display.wait_for_view().children[0].text, "Ask");

    // An update that wants no more goes on by itself, and one that wants more asks.
    drop("1.1", "[]");
    until("version 1.1", || display.wait_for_status(AppStatus::Running).version == "1.1");
    drop("1.2", r#"["entities", "microphone"]"#);
    assert_eq!(display.wait_for_status(AppStatus::NeedsReview).version, "1.2");
    display.command(AppCommand::Allow);
    display.wait_for_status(AppStatus::Running);
    display.wait_for_view();

    display.command(AppCommand::Stop);
    display.wait_for_status(AppStatus::Stopped);
    // Its entities stay in Home Assistant, without a state.
    until("no state", || service_entities(&service)[0].entity.state.is_null());
    display.command(AppCommand::Opened { view: "main".into(), width: 800., height: 400. });
    display.wait_for_status(AppStatus::Running);
    display.wait_for_view();

    fs::write(drop_folder(&folder).join("broken.zip"), "nonsense").unwrap();
    display.wait_for("the refusal", |event| if let Event::AppNotification { title, .. } = event { title.contains("broken.zip").then_some(()) } else { None });
    assert!(drop_folder(&folder).join("broken.zip.failed").exists());

    display.command(AppCommand::Uninstall);
    display.wait_for("an empty list", |event| if let Event::Apps { apps } = event { apps.is_empty().then_some(()) } else { None });
    assert!(!folder.join("apps/data/dev.example.test").exists() && service_entities(&service).is_empty());
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

fn service_entities(service: &Service) -> Vec<AppEntity> {
    service.app_entities()
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let patience = Instant::now() + Duration::from_secs(10);
    while !holds() {
        assert!(Instant::now() < patience, "timed out: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_app_takes_its_voice_commands_from_the_assistant() {
    const LISTENER: &str = r#"
import rosebush
app = rosebush.App()

@app.on("voice-command")
def said(event):
    app.show(rosebush.text(f"{event['intent']}: {event['text']} {event['slots']}"))

app.set_voice_commands("[Dim]\ndim [my] $lamp{lamp} to (0..100){level} [percent]", {"lamp": ["desk", "shelf"]}, strip=True)
try:
    app.set_voice_commands("[Dim]\ndim (it")
except rosebush.Refused as error:
    app.show(rosebush.text(str(error)))
app.run()
"#;
    let folder = temporary("spoken");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled) = (false, false, false);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let partial = folder.join("partial");
    pack(&partial, &[("manifest.json", &manifest("1.0", r#"["voice-commands"]"#)), ("main.py", LISTENER), ("rosebush.py", SDK), ("icon.png", "x")]);
    fs::rename(partial, drop_folder(&folder).join("spoken.zip")).unwrap();
    display.wait_for_status(AppStatus::NeedsReview);
    display.command(AppCommand::Allow);
    assert_eq!(display.wait_for_view().text, "Line 2: \")\" is missing");

    // The sentences from before the mistake still count.
    assert!(service.find_command("Turn on the light.", "", false).is_none());
    let Some(Found::App(command)) = service.find_command("Hey Jarvis, please dim the desk to 40%.", "Hey Jarvis", false) else { panic!("it is for the app") };
    service.tell_apps(command);
    assert_eq!(display.wait_for_view().text, "Dim: dim desk to 40 percent {'lamp': 'desk', 'level': 40}");

    // Rosebush knows the app by its name, and has commands of its own.
    let own = |text| match service.find_command(text, "", false) {
        Some(Found::Rosebush(command)) => service.read_command(&command),
        _ => None,
    };
    assert_eq!(own("open the test app"), Some(Order::Open(Screen::App("dev.example.test".into()))));
    assert_eq!(own("open the other app"), None);
    assert!(service.find_command("open the test app", "", true).is_none(), "apps only");
    assert_eq!(service.alarm_app(), None);

    display.command(AppCommand::Stop);
    until("the sentences go with the app", || service.find_command("dim desk to 40", "", false).is_none());
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

/// The first app in the documentation.
#[test]
fn the_counter_counts() {
    let text = include_str!("../../../docs/apps.md");
    let block = |start: &str| text.split_once(start).unwrap().1.split_once("\n```").unwrap().0;
    let folder = temporary("counter");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled) = (false, false, false);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let partial = folder.join("partial");
    pack(&partial, &[("manifest.json", block("```json manifest\n")), ("main.py", block("```python counter\n")), ("rosebush.py", SDK)]);
    fs::rename(partial, drop_folder(&folder).join("counter.zip")).unwrap();
    display.wait_for_status(AppStatus::NeedsReview);
    let command = |display: &Display, command| display.0.get_ref().write_all(to_line(&Request::App { app: "dev.example.counter".into(), command }).as_bytes()).unwrap();
    command(&display, AppCommand::Allow);
    assert_eq!(display.wait_for_view().children[0].children[2].text, "0");
    command(&display, AppCommand::Input { view: "main".into(), id: "add".into(), value: Value::Null });
    assert_eq!(display.wait_for_view().children[0].children[2].text, "1");
    until("the state", || service_entities(&service)[0].entity.state == 1);
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

/// The alarm in the examples, with an alarm that is due.
#[test]
fn the_alarm_rings_until_someone_stops_it() {
    const ALARM: &str = "dev.rosebush.alarm";
    let folder = temporary("alarm");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled) = (false, false, false);
    settings.save(&folder).unwrap();
    let data = folder.join("apps/data").join(ALARM);
    fs::create_dir_all(&data).unwrap();
    let due = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 5;
    let alarm = json!({"id": 1, "hour": 7, "minute": 0, "days": [], "name": "Gym", "on": false, "snooze": due, "since": due});
    fs::write(data.join("alarms.json"), json!({"alarms": [alarm], "last": 1}).to_string()).unwrap();
    let saved = || serde_json::from_slice::<Value>(&fs::read(data.join("alarms.json")).unwrap()).unwrap();

    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let partial = folder.join("partial");
    let files = [
        ("manifest.json", include_str!("../../../examples/apps/alarm/manifest.json")),
        ("main.py", include_str!("../../../examples/apps/alarm/main.py")),
        ("schedule.py", include_str!("../../../examples/apps/alarm/schedule.py")),
        ("ui/alarms.slint", include_str!("../../../examples/apps/alarm/ui/alarms.slint")),
        ("sound.py", include_str!("../../../examples/apps/alarm/sound.py")),
        ("rosebush.py", SDK),
        ("icon.png", "x"),
    ];
    pack(&partial, &files);
    fs::rename(partial, drop_folder(&folder).join("alarm.zip")).unwrap();
    display.wait_for_status(AppStatus::NeedsReview);
    let command = |display: &Display, command| display.0.get_ref().write_all(to_line(&Request::App { app: ALARM.into(), command }).as_bytes()).unwrap();
    let dialog = |display: &mut Display| display.wait_for("the question", |event| if let Event::AppDialog { dialog, .. } = event { Some(dialog) } else { None });
    let state = |id: &str| service_entities(&service).into_iter().find(|entity| entity.entity.id == id).unwrap().entity.state;
    command(&display, AppCommand::Allow);
    let question = dialog(&mut display);
    assert_eq!((question.title.as_str(), question.text.as_str()), ("7:00 AM", "Gym"));
    assert!(question.alert && question.buttons == ["Stop", "Snooze 9 min"], "{question:?}");
    until("ringing", || state("ringing") == true);

    // Snoozed, it is still to come.
    command(&display, AppCommand::Answer { dialog: question.id, button: "Snooze 9 min".into(), text: String::new() });
    until("quiet", || state("ringing") == false);
    assert!(state("next_alarm").is_string() && saved()["alarms"][0]["snooze"].as_f64().unwrap() > due as f64 + 500.);

    // Switched off, it is not.
    command(&display, AppCommand::Input { view: "main".into(), id: "State.switch".into(), value: json!([1, false]) });
    until("no alarm", || state("next_alarm").is_null());

    // It writes times as Rosebud does, and has a place in Settings.
    fs::write(folder.join("settings.json"), json!({"use_24_hour_mode": true, "week_starts_on_monday": true}).to_string()).unwrap();
    display.wait_for("24 hours", |event| if let Event::AppProperties { values, .. } = event { (values.get("alarms")?[0]["time"] == "7:00" && values["alarms"][0]["period"] == "" && values["alarms"][0]["week"][0]["name"] == "Mon").then_some(()) } else { None });
    command(&display, AppCommand::Input { view: "settings".into(), id: "snooze".into(), value: json!(15.2) });
    display.wait_for("the snooze", |event| if let Event::AppView { view, root: Some(root), .. } = event { (view == "settings" && json!(root).to_string().contains("Snooze for 15 minutes")).then_some(()) } else { None });
    assert_eq!(saved()["snooze"], 15);

    // A file as its sound. Nothing can play it here, so the old sound stays.
    let shared = folder.join("files/tune.mp3");
    fs::write(&shared, "no music").unwrap();
    command(&display, AppCommand::Input { view: "settings".into(), id: "choose-sound".into(), value: Value::Null });
    let question = dialog(&mut display);
    assert!(question.file.is_some_and(|filter| filter.extensions.contains(&"mp3".to_owned())));
    command(&display, AppCommand::Answer { dialog: question.id, button: "OK".into(), text: shared.to_string_lossy().into_owned() });
    assert!(dialog(&mut display).text.contains("not a sound"));
    assert_eq!(saved()["sound"], "");
    assert!(!data.join("own-sound.new").exists());

    // A new one, on Saturdays and with a label.
    let input = |display: &Display, id: &str, value: Value| command(display, AppCommand::Input { view: "main".into(), id: id.into(), value });
    input(&display, "State.add", json!([]));
    let question = dialog(&mut display);
    assert_eq!(question.time.map(|time| (time.hour, time.minute)), Some((7, 0)));
    command(&display, AppCommand::Answer { dialog: question.id, button: "OK".into(), text: "08:05".into() });
    until("two alarms", || saved()["alarms"].as_array().unwrap().len() == 2);
    input(&display, "State.toggle-day", json!([2, 5]));
    input(&display, "State.change-label", json!([2]));
    let question = dialog(&mut display);
    command(&display, AppCommand::Answer { dialog: question.id, button: "OK".into(), text: "Swim".into() });
    until("the label", || saved()["alarms"][1]["name"] == "Swim");
    until("the new alarm", || state("next_alarm").as_str().is_some_and(|time| time.contains("T08:05:00")));
    let new = &saved()["alarms"][1];
    assert_eq!((&new["id"], &new["days"], &new["name"], &new["on"]), (&json!(2), &json!([5]), &json!("Swim"), &json!(true)));
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

/// A browser and an app, by way of the code on the screen.
#[test]
fn phones_reach_the_pages_of_an_app() {
    const PROGRAM: &str = r#"
import os, rosebush
app = rosebush.App()

def check(path):
    if open(path).read() == "bad":
        raise ValueError("That is a bad one")

@app.on("input")
def used(event):
    if event["id"] == "receive":
        path = app.receive_file("A note", ["txt"], check=check)
        app.show(rosebush.text(f"{os.path.relpath(path, rosebush.DATA)}: {open(path).read()}" if path else "nothing"))
    elif event["id"] == "open":
        app.show(rosebush.qr_code(app.open_page("web/index.html")["address"]))
    elif event["id"] == "leave":
        os._exit(0)

@app.on("page-message")
def sent(event):
    if event["data"] == "no":
        app.refuse_page(event, "Not that")
    elif event["file"]:
        app.answer_page(event, open(event["file"]["path"]).read())
    else:
        app.answer_page(event, {"doubled": event["data"]["number"] * 2})

app.show(rosebush.text("ready"))
app.run()
"#;
    let folder = temporary("app-pages");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled, settings.upload_port) = (false, false, false, 0);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let partial = folder.join("partial");
    pack(&partial, &[("manifest.json", &manifest("1.0", r#"["network"]"#)), ("main.py", PROGRAM), ("rosebush.py", SDK), ("icon.png", "x"), ("web/index.html", "<p>"), ("web/more.js", "1")]);
    fs::rename(partial, drop_folder(&folder).join("pages.zip")).unwrap();
    display.wait_for_status(AppStatus::NeedsReview);
    display.command(AppCommand::Allow);
    display.wait_for_view();
    let client = reqwest::blocking::Client::new();
    let post = |address: String, body: &'static str| {
        let answer = client.post(address).body(body).send().unwrap();
        (answer.status().as_u16(), answer.text().unwrap())
    };
    let question = |display: &mut Display| display.wait_for("the code", |event| if let Event::AppDialog { dialog, .. } = event { Some(dialog) } else { None });

    // Rosebush's own page. What does not fit can be tried again.
    display.input("receive");
    let dialog = question(&mut display);
    assert!(dialog.title == "A note" && client.get(&dialog.qr).send().unwrap().text().unwrap().contains("accept=\".txt\""));
    let to = |name: &str| format!("{}file?name={name}", dialog.qr);
    assert_eq!(post(to("a.mp3"), "x"), (400, "This has to be one of these: .txt".into()));
    assert_eq!(post(to("a.txt"), "bad"), (400, "That is a bad one".into()));
    assert_eq!(post(to("..%2Fa.txt"), "good"), (200, "null".into()));
    display.wait_for("the code goes", |event| matches!(event, Event::AppDialogClosed { dialog: closed, .. } if closed == dialog.id).then_some(()));
    assert_eq!(display.wait_for_view().text, "a.txt: good");
    until("the page closes", || client.get(&dialog.qr).send().is_ok_and(|answer| answer.status() == 404) || client.get(&dialog.qr).send().is_err());

    // Someone closes the code instead.
    display.input("receive");
    let dialog = question(&mut display);
    display.command(AppCommand::Answer { dialog: dialog.id, button: "Cancel".into(), text: String::new() });
    assert_eq!(display.wait_for_view().text, "nothing");

    // A page of the app's own.
    display.input("open");
    let address = display.wait_for_view().text;
    let get = |name: &str| client.get(format!("{address}{name}")).send().unwrap().status().as_u16();
    assert_eq!((get(""), get("more.js"), get("rosebush.js"), get("main.py"), get("..%2Fmain.py")), (200, 200, 200, 404, 404));
    assert_eq!(post(format!("{address}send"), "{\"number\": 21}"), (200, "{\"doubled\":42}".into()));
    assert_eq!(post(format!("{address}send"), "\"no\""), (400, "Not that".into()));
    assert_eq!(post(format!("{address}file?name=b"), "content"), (200, "\"content\"".into()));
    assert_eq!(fs::read_dir(folder.join("apps/data/dev.example.test/.incoming")).unwrap().count(), 0);

    // It goes with the program.
    display.input("leave");
    until("no page without the app", || client.get(&address).send().map_or(true, |answer| answer.status() == 404));
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

/// A file from the shared folder becomes the notification sound.
#[test]
fn a_shared_file_can_be_the_notification_sound() {
    let folder = temporary("sound");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled, settings.notification_volume) = (false, false, false, 0.);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    let mut display = Display::connect(&folder);
    let shared = folder.join("files/LocalSend");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join("no.mp3"), "no music").unwrap();
    // A tenth of a second of silence.
    let mut sound = b"RIFF\x64\x06\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x40\x06\0\0".to_vec();
    sound.extend([0; 1600]);
    fs::write(shared.join("ding.wav"), &sound).unwrap();
    let choose = |display: &Display, name: &str| display.0.get_ref().write_all(to_line(&Request::ChooseSound { path: shared.join(name).to_string_lossy().into_owned() }).as_bytes()).unwrap();
    for name in ["no.mp3", "missing.mp3"] {
        choose(&display, name);
        display.wait_for("the problem", |event| if let Event::Upload { problem, .. } = event { (!problem.is_empty()).then_some(()) } else { None });
    }
    choose(&display, "ding.wav");
    display.wait_for("the new sound", |event| if let Event::Settings(settings) = event { (settings.notification_sound == "ding.wav").then_some(()) } else { None });
    assert_eq!(fs::read(folder.join("notification-sound")).unwrap(), sound);
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn strangers_are_refused() {
    let folder = temporary("strangers");
    let mut settings = Settings::default();
    (settings.voice.enabled, settings.sendspin.enabled, settings.remote.enabled) = (false, false, false);
    settings.save(&folder).unwrap();
    let service = Service::start(&folder).unwrap();
    for line in ["{\"type\":\"hello\",\"token\":\"guess\"}\n", "{\"type\":\"get-volumes\"}\n", "nonsense\n"] {
        let mut stream = UnixStream::connect(socket_path(&folder)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(line.as_bytes()).unwrap();
        assert_eq!(stream.read(&mut [0; 10]).unwrap(), 0, "{line}");
    }
    service.stop_apps();
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn entities_keep_their_numbers_and_have_valid_states() {
    let key = entity_key("dev.example.lamp", "power");
    assert_eq!(key, entity_key("dev.example.lamp", "power"));
    assert!(key >= 256 && key != entity_key("dev.example.lam", "ppower"));
    let entity = |id: &str, kind, state: Value| Entity { id: id.into(), kind, state, options: vec!["A".into()], ..Default::default() };
    assert!(check_entities(&[entity("a", EntityKind::Sensor, json!(1.5)), entity("b", EntityKind::Select, json!("A"))]).is_ok());
    for bad in [entity("a", EntityKind::Sensor, json!("1")), entity("a", EntityKind::Select, json!("B")), entity("A b", EntityKind::Switch, Value::Null)] {
        assert!(check_entities(std::slice::from_ref(&bad)).is_err(), "{bad:?}");
    }
    assert!(check_entities(&[entity("a", EntityKind::Switch, Value::Null), entity("a", EntityKind::Button, Value::Null)]).is_err());
    assert!(matches(&["light.*".into()], "light.desk") && !matches(&["light.desk".into()], "light.desk_2"));
}
