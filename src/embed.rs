//! Runs the Slint files of apps inside this window, with the colours, type and parts of Rosebud.
use i_slint_compiler::langtype::Type;
use rosebush_protocol::apps::SlintView;
use serde_json::Map;
use slint::ComponentFactory;
use slint_interpreter::{CompilationResult, Compiler, ComponentDefinition, ComponentHandle, ComponentInstance, DiagnosticLevel, SendableCompilationResult, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

static TOOLKIT: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/toolkit.rs"));
/// The component around the one of the app.
const FRAME: &str = "RosebushFrame";

/// The properties that an app has set, by global.
pub type Properties = BTreeMap<String, Map<String, serde_json::Value>>;

/// The colours for `Frame`s, and how they write times.
#[derive(Clone)]
pub struct Look {
    pub schemes: Value,
    pub dark: bool,
    pub use_24_hour: bool,
    pub week_starts_on_monday: bool,
}

/// Writes the files that apps import to where the compiler can read them.
fn toolkit() -> Result<PathBuf, String> {
    // Several views compile at the same time. Not only once, because the data folder can move.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap();
    let folder = rosebush_protocol::data_directory().join("apps/toolkit");
    for (name, contents) in TOOLKIT {
        let path = folder.join(name);
        if fs::read(&path).is_ok_and(|old| old == *contents) {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap_or(&folder)).and_then(|()| fs::write(&path, contents)).map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    }
    Ok(folder)
}

/// Takes a second or more, so not for the window's thread.
pub fn compile(view: &SlintView) -> Result<SendableCompilationResult, String> {
    let toolkit = toolkit()?;
    let file = Path::new(&view.file);
    let name = file.file_name().and_then(|name| name.to_str()).ok_or("There is no such Slint file in the app")?;
    let source = format!(
        r#"import {{ Palette }} from "std-widgets.slint";
import {{ MaterialPalette, MaterialWindowAdapter }} from "@material";
import {{ Rosebush }} from "@rosebush";
import {{ {component} as AppRoot }} from "{name}";
export {{ MaterialPalette, Rosebush }}
export * from "{name}";
export component {FRAME} inherits Window {{
    in property <bool> dark: true;
    background: transparent;
    default-font-family: "Roboto";
    default-font-size: 16px;
    changed dark => {{ Palette.color-scheme = root.dark ? ColorScheme.dark : ColorScheme.light; }}
    init => {{
        Palette.color-scheme = root.dark ? ColorScheme.dark : ColorScheme.light;
        MaterialWindowAdapter.disable_hover = true;
    }}
    AppRoot {{ width: 100%; height: 100%; }}
}}
"#,
        component = view.component
    );
    let mut compiler = Compiler::new();
    compiler.set_style("fluent".into());
    compiler.set_edition((1, 19));
    compiler.set_library_paths([("material".into(), toolkit.join("material-1.1.0/material.slint")), ("rosebush".into(), toolkit.join("ui/toolkit.slint"))].into());
    let mut building = pin!(compiler.build_from_source(source, file.with_file_name("rosebush-frame.slint")));
    // It only waits for files, and does so in place.
    let result = loop {
        if let Poll::Ready(result) = building.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            break result;
        }
    };
    if result.has_errors() || result.component(FRAME).is_none() {
        let errors: Vec<_> = result.diagnostics().filter(|problem| problem.level() == DiagnosticLevel::Error).take(4).map(|problem| problem.to_string()).collect();
        return Err(errors.join("\n"));
    }
    Ok(result.into_send())
}

type Tell = dyn Fn(String, serde_json::Value);

/// A compiled view. It gets a new instance whenever the place that shows it is drawn anew.
pub struct Frame {
    state: Rc<State>,
}

struct State {
    definition: ComponentDefinition,
    instance: RefCell<Option<slint::Weak<ComponentInstance>>>,
    look: RefCell<Look>,
    properties: RefCell<Properties>,
    tell: Box<Tell>,
}

impl Frame {
    /// `tell` hears of the callbacks that the app's globals export, and of what they were called with.
    pub fn new(compiled: SendableCompilationResult, look: Look, properties: Properties, tell: impl Fn(String, serde_json::Value) + 'static) -> Option<Self> {
        let definition = CompilationResult::from(compiled).component(FRAME)?;
        Some(Self { state: Rc::new(State { definition, instance: RefCell::default(), look: RefCell::new(look), properties: RefCell::new(properties), tell: Box::new(tell) }) })
    }

    /// For a `ComponentContainer`.
    pub fn factory(&self) -> ComponentFactory {
        let state = self.state.clone();
        ComponentFactory::new(move |context| match state.definition.create_embedded(context) {
            Ok(instance) => {
                state.connect(&instance);
                state.show_look(&instance);
                for (global, values) in &*state.properties.borrow() {
                    state.set(&instance, global, values);
                }
                *state.instance.borrow_mut() = Some(instance.as_weak());
                Some(instance)
            }
            Err(error) => {
                log::error!("Could not show an app: {error}");
                None
            }
        })
    }

    pub fn set_look(&self, look: Look) {
        *self.state.look.borrow_mut() = look;
        if let Some(instance) = self.state.instance() {
            self.state.show_look(&instance);
        }
    }

    pub fn set_properties(&self, global: &str, values: &Map<String, serde_json::Value>) {
        self.state.properties.borrow_mut().entry(global.to_owned()).or_default().extend(values.clone());
        if let Some(instance) = self.state.instance() {
            self.state.set(&instance, global, values);
        }
    }
}

impl State {
    fn instance(&self) -> Option<ComponentInstance> {
        self.instance.borrow().as_ref().and_then(slint::Weak::upgrade)
    }

    fn show_look(&self, instance: &ComponentInstance) {
        let look = self.look.borrow();
        let mut shown = instance.set_global_property("MaterialPalette", "schemes", look.schemes.clone()).and_then(|()| instance.set_property("dark", look.dark.into()));
        for (name, value) in [("dark", look.dark), ("use-24-hour", look.use_24_hour), ("week-starts-on-monday", look.week_starts_on_monday)] {
            shown = shown.and_then(|()| instance.set_global_property("Rosebush", name, value.into()));
        }
        if let Err(error) = shown {
            log::error!("An app does not get the look: {error}");
        }
    }

    /// The names and types of what a global exports.
    fn members(&self, global: &str) -> Vec<(String, Type)> {
        self.definition.global_properties_and_callbacks(global).into_iter().flatten().map(|(name, (kind, _))| (name, kind)).collect()
    }

    fn set(&self, instance: &ComponentInstance, global: &str, values: &Map<String, serde_json::Value>) {
        let members = self.members(global);
        for (name, value) in values {
            let known = members.iter().find(|(member, _)| member.replace('_', "-") == name.replace('_', "-"));
            let set = match known {
                Some((member, kind)) => json::value_from_json(kind, value).and_then(|value| instance.set_global_property(global, member, value).map_err(|error| error.to_string())),
                None => Err("the view exports no such property".into()),
            };
            if let Err(error) = set {
                log::warn!("Could not set {global}.{name} of an app: {error}");
            }
        }
    }

    fn connect(self: &Rc<Self>, instance: &ComponentInstance) {
        let globals: Vec<_> = self.definition.globals().filter(|global| global != "MaterialPalette").collect();
        for global in globals {
            for (name, kind) in self.members(&global) {
                // Nobody could answer in time where the view wants a result.
                if !matches!(&kind, Type::Callback(function) if function.return_type == Type::Void) {
                    continue;
                }
                let (state, action) = (Rc::downgrade(self), global == "Rosebush" && name == "action");
                let id = format!("{global}.{name}");
                let connected = instance.set_global_callback(&global, &name, move |arguments| {
                    if let Some(state) = state.upgrade() {
                        let mut arguments: Vec<_> = arguments.iter().map(|argument| json::value_to_json(argument).unwrap_or_default()).collect();
                        match arguments.first() {
                            Some(serde_json::Value::String(id)) if action => (state.tell)(id.clone(), serde_json::Value::Null),
                            _ => (state.tell)(id.clone(), std::mem::take(&mut arguments).into()),
                        }
                    }
                    Value::Void
                });
                if let Err(error) = connected {
                    log::warn!("Could not follow {global}.{name} of an app: {error}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toolkit_is_complete_and_errors_have_words() {
        let folder = std::env::temp_dir().join(format!("rosebud-embed-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        // No other test of this program uses the data folder.
        unsafe { std::env::set_var("XDG_DATA_HOME", &folder) };
        let view = |source: &str| {
            let file = folder.join("app.slint");
            fs::write(&file, source).unwrap();
            SlintView { file: file.to_string_lossy().into_owned(), component: "App".into() }
        };
        let good = view(r#"import { Label, Card, Tile, SliderTile, AppIcons, Theme, Rosebush, MaterialPalette } from "@rosebush"; import { FilledButton } from "@material";
            export global State { in property <int> count; callback pressed(int); }
            export component App inherits Rectangle { background: MaterialPalette.surface; FilledButton { text: State.count; icon: AppIcons.add; clicked => { State.pressed(3); Rosebush.action("x"); } } }"#);
        assert_eq!(compile(&good).err(), None);
        let documented = include_str!("../docs/apps.md").split_once("```slint\n").unwrap().1.split_once("\n```").unwrap().0;
        let documented = compile(&SlintView { component: "Gauge".into(), ..view(documented) }).unwrap();
        let documented = CompilationResult::from(documented).component(FRAME).unwrap();
        assert!(documented.global_callbacks("State").unwrap().any(|name| name == "set-target"));
        let error = compile(&view("export component App { Oops { } }")).err().unwrap();
        assert!(error.contains("Oops"), "{error}");
        assert!(compile(&view("component Other { }")).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
