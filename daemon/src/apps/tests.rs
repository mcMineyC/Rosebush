//! Real programs, real zip files and a real service, without sound.
use super::package::tests::{pack, temporary};
use super::*;
use crate::settings::Settings;
use rosebush_protocol::apps::drop_folder;
use rosebush_protocol::{Event, Request, from_line};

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
        ))

@app.on("entity-command")
def command(event):
    app.set_state(event["entity"], event["value"])

app.set_entities(rosebush.entity("select", "mode", "Mode", options=["Quiet", "Bright"], state="Quiet"))
app.set_properties("State", level=0.5)
app.show(rosebush.column(rosebush.button("ask", "Ask"), rosebush.image("icon.png")))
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

    // A display that connects later sees the same.
    assert_eq!(Display::connect(&folder).wait_for_view(), view);

    // Asking and answering.
    display.input("ask");
    let dialog = display.wait_for("a dialog", |event| if let Event::AppDialog { dialog, .. } = event { Some(dialog) } else { None });
    assert_eq!(dialog.buttons, ["No", "Yes"]);
    display.command(AppCommand::Answer { dialog: dialog.id, button: "Yes".into(), text: String::new() });
    assert_eq!(display.wait_for_view().text, "Yes");

    // It gets no further than its manifest says.
    display.input("limits");
    let said: Vec<_> = display.wait_for_view().children.into_iter().map(|child| child.text).collect();
    assert!(said[0].contains("permission \"home\""), "{said:?}");
    assert!(said[1].contains("Could not understand"), "{said:?}");
    assert!(said[2].contains("no picture"), "{said:?}");
    assert!(said[3].contains("not a state"), "{said:?}");
    assert!(said[4].ends_with("apps/data/dev.example.test"), "{said:?}");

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
