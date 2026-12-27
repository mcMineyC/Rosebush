//! The apps on the screen: their page, their widgets, their questions and their place in Settings.
//! `rosebush` runs them, and this draws what they show.
use crate::daemon::Daemon;
use crate::embed::{self, Frame, Look, Properties};
use crate::{files, qr};
use crate::layout::{self, Pictures};
use crate::video::Videos;
use crate::{AppDialog, AppEntry, AppNode, AppView, AppWidget, Apps as Screen, FilePlace, FileRow, MainWindow, ReturnPlace, Setup, Sounds};
use rosebush_protocol::{Request, SOUND_EXTENSIONS};
use rosebush_protocol::apps::{AppCommand, AppInfo, AppStatus, DialogRequest, Field, Kind, MAIN_VIEW, Node, SETTINGS_VIEW, SlintView, WidgetSize};
use serde_json::{Value, json};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread;
use std::time::SystemTime;

/// App and view.
pub type Place = (String, String);

const PAGE: (f32, f32) = (872., 436.);
const FULL_SCREEN: (f32, f32) = (1024., 536.);
/// What an app gains without its title bar, as in `AppsPage`.
const TITLE_BAR: f32 = 56.;
const FULL_SCREEN_TITLE_BAR: f32 = 64.;
/// Where the display can return to by itself, besides apps, in the order of the pages.
const PAGES: [(&str, &str); 4] = [("for-you", "For you"), ("today", "Today"), ("media", "Media"), ("home-control", "Home control")];
pub const APPS_PAGE: i32 = 4;
const PAGE_PADDING: f32 = 24.;
/// Below the heading, as in `AppOwnSettings`.
const SETTINGS: (f32, f32) = (590., 472.);
const SETTINGS_PADDING: f32 = 20.;
const WIDGET_HEIGHT: f32 = 180.;
const WIDGET_PADDING: f32 = 20.;
const WIDGET_GAP: f32 = 16.;
/// No picture on this screen needs more, and big ones would fill the memory of a Raspberry Pi.
const MAX_PICTURE: u32 = 1024;
const ICON_SIZE: u32 = 192;

/// The button that leaves an app where it is.
const KEEP: &str = "Cancel";

/// What waits for an answer.
enum Question {
    App(String, DialogRequest),
    /// A text field in a view. It has no room for the keyboard where it is.
    Field(Place, String, Field),
    /// Whether to uninstall this app.
    Uninstall(String),
    /// Which file should be the notification sound.
    Sound,
    /// Where Rosebush should keep its data.
    DataFolder,
    /// Whether to move the data into this folder, or back to the usual one if it is empty.
    MoveData(String),
}

impl Question {
    /// Which files it asks for: `None` if it asks for something else, and `Some(None)` for a folder.
    fn files(&self) -> Option<Option<Vec<String>>> {
        match self {
            Self::App(_, DialogRequest { file: Some(filter), .. }) => Some(Some(filter.extensions.clone())),
            Self::Sound => Some(Some(SOUND_EXTENSIONS.map(str::to_owned).to_vec())),
            Self::DataFolder => Some(None),
            _ => None,
        }
    }
}

/// A view from a Slint file.
enum Embedded {
    Compiling,
    Ready(Frame),
    Failed(String),
}

#[derive(Default)]
struct State {
    infos: Vec<AppInfo>,
    roots: HashMap<Place, Node>,
    properties: BTreeMap<String, Properties>,
    /// With the file's time, to see when it has changed.
    embedded: HashMap<Place, (SlintView, Option<SystemTime>, Embedded)>,
    /// The parts that the window shows.
    nodes: HashMap<Place, Rc<VecModel<AppNode>>>,
    /// The views that the apps know to be open, with their sizes.
    open: BTreeMap<Place, (f32, f32)>,
    questions: VecDeque<Question>,
    /// The open folder, while a question asks for a file.
    folder: Option<PathBuf>,
}

/// Pictures from files, kept until the files change.
#[derive(Default)]
struct Album(RefCell<HashMap<String, (Option<SystemTime>, Option<Image>)>>);

impl Album {
    fn get(&self, path: &str, limit: u32) -> Option<Image> {
        let time = modified(path);
        let mut pictures = self.0.borrow_mut();
        let known = pictures.get(path).filter(|(known, _)| *known == time);
        if known.is_none() {
            let picture = load(path, limit).inspect_err(|error| log::warn!("No picture from {path}: {error}")).ok();
            pictures.insert(path.to_owned(), (time, picture));
        }
        pictures[path].1.clone()
    }
}

impl Pictures for Album {
    fn load(&self, path: &str) -> Option<Image> {
        if path.is_empty() { None } else { self.get(path, MAX_PICTURE) }
    }
}

fn modified(path: &str) -> Option<SystemTime> {
    Path::new(path).metadata().and_then(|about| about.modified()).ok()
}

fn load(path: &str, limit: u32) -> Result<Image, String> {
    let mut reader = image::ImageReader::open(path).and_then(|reader| reader.with_guessed_format()).map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut picture = reader.decode().map_err(|error| error.to_string())?;
    if picture.width().max(picture.height()) > limit {
        picture = picture.thumbnail(limit, limit);
    }
    let picture = picture.into_rgba8();
    Ok(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&picture, picture.width(), picture.height())))
}

pub struct Apps {
    ui: slint::Weak<MainWindow>,
    daemon: Rc<Daemon>,
    state: RefCell<State>,
    look: RefCell<Option<Look>>,
    album: Album,
    videos: Rc<Videos>,
}

impl Apps {
    pub fn start(ui: &MainWindow, daemon: Rc<Daemon>) -> Rc<Self> {
        let tell = daemon.clone();
        let videos = Videos::new(ui, move |(app, view), id, value| {
            tell.send(&Request::App { app: app.clone(), command: AppCommand::Input { view: view.clone(), id: id.to_owned(), value } });
        });
        let apps = Rc::new(Self { ui: ui.as_weak(), daemon, state: RefCell::default(), look: RefCell::default(), album: Album::default(), videos });
        let screen = ui.global::<Screen>();
        macro_rules! on {
            ($callback:ident, |$apps:ident $(, $argument:ident)*| $body:expr) => {{
                let weak = Rc::downgrade(&apps);
                screen.$callback(move |$($argument),*| {
                    if let Some($apps) = weak.upgrade() {
                        $body
                    }
                });
            }};
        }
        on!(on_moved, |apps| apps.follow_views());
        on!(on_open, |apps, app| apps.open(&app));
        on!(on_open_settings, |apps, app| apps.open_settings(&app));
        on!(on_leave, |apps| apps.open(""));
        on!(on_command, |apps, app, command| {
            let command = match command.as_str() {
                "allow" => AppCommand::Allow,
                "start" => AppCommand::Start,
                "stop" => AppCommand::Stop,
                "uninstall" => AppCommand::Uninstall,
                "show-widgets" => AppCommand::ShowWidgets(true),
                _ => AppCommand::ShowWidgets(false),
            };
            apps.send(&app, command);
        });
        on!(on_ask_uninstall, |apps, app| {
            apps.state.borrow_mut().questions.push_front(Question::Uninstall(app.into()));
            apps.show_question();
        });
        on!(on_answer, |apps, button, text| apps.answer(&button, &text));
        on!(on_browse, |apps, folder| apps.browse(PathBuf::from(folder.as_str())));
        let setup = ui.global::<Setup>();
        let ask = |question: fn() -> Question| {
            let weak = Rc::downgrade(&apps);
            move || {
                if let Some(apps) = weak.upgrade() {
                    apps.state.borrow_mut().questions.push_front(question());
                    apps.show_question();
                }
            }
        };
        ui.global::<Sounds>().on_choose_file(ask(|| Question::Sound));
        setup.on_choose_data_folder(ask(|| Question::DataFolder));
        setup.on_reset_data_folder(ask(|| Question::MoveData(String::new())));
        on!(on_tapped, |apps, app, view, id| apps.input((app.into(), view.into()), id.into(), Value::Null));
        on!(on_switched, |apps, app, view, id, to| apps.change((app.into(), view.into()), id.into(), json!(to), |node| node.on = to));
        on!(on_leveled, |apps, app, view, id, value| {
            // Two digits are more than a finger can aim at.
            let value = (f64::from(value) * 100.).round() / 100.;
            apps.change((app.into(), view.into()), id.into(), json!(value), |node| {
                node.value = Some(value as f32);
                node.on |= node.kind == Kind::LevelTile;
            });
        });
        on!(on_chosen, |apps, app, view, id, option| apps.change((app.into(), view.into()), id.into(), json!(option.as_str()), |node| node.text = option.to_string()));
        on!(on_typing, |apps, app, view, id| apps.type_into((app.into(), view.into()), id.into()));
        apps
    }

    fn send(&self, app: &str, command: AppCommand) {
        self.daemon.send(&Request::App { app: app.to_owned(), command });
    }

    /// `None` when the window is gone.
    fn screen(&self, show: impl FnOnce(&Screen)) {
        if let Some(ui) = self.ui.upgrade() {
            show(&ui.global::<Screen>());
        }
    }

    // From rosebush

    pub fn show_list(self: &Rc<Self>, infos: Vec<AppInfo>) {
        let gone = {
            let mut state = self.state.borrow_mut();
            let exists = |app: &str| infos.iter().any(|info| info.id == app);
            state.roots.retain(|(app, _), _| exists(app));
            state.nodes.retain(|(app, _), _| exists(app));
            state.properties.retain(|app, _| exists(app));
            state.embedded.retain(|(app, _), _| exists(app));
            let asked = state.questions.len();
            state.questions.retain(|question| !matches!(question, Question::Uninstall(app) if !exists(app)));
            let answered = state.questions.len() < asked;
            state.infos = infos;
            answered
        };
        if gone {
            self.show_question();
        }
        self.show_entries();
        self.compile_views();
        self.show_views();
        self.follow_views();
    }

    fn show_entries(&self) {
        self.screen(|screen| {
            let state = self.state.borrow();
            let entries: Vec<_> = state.infos.iter().map(|info| self.entry(info)).collect();
            let current = screen.get_current().id;
            let details = screen.get_details();
            if !details.is_empty() && !entries.iter().any(|entry| entry.id == details) {
                screen.set_details("".into());
            }
            screen.set_current(entries.iter().find(|entry| entry.id == current).cloned().unwrap_or_default());
            let own_settings = screen.get_settings_entry().id;
            screen.set_settings_entry(entries.iter().find(|entry| entry.id == own_settings).cloned().unwrap_or_default());
            screen.set_items(ModelRc::new(VecModel::from(entries)));
        });
        self.show_return();
    }

    /// Works out where the display returns to by itself. An app counts only while it runs, and For you takes its place otherwise.
    pub fn show_return(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let setup = ui.global::<Setup>();
        let state = self.state.borrow();
        let wanted = String::from(setup.get_return_to());
        let app = wanted.strip_prefix("app:").and_then(|id| state.infos.iter().find(|info| info.id == id));
        let running = app.filter(|info| info.status == AppStatus::Running);
        let page = PAGES.iter().position(|(id, _)| *id == wanted).unwrap_or(0);
        setup.set_return_page(if running.is_some() { APPS_PAGE } else { page as i32 });
        setup.set_return_app(running.map(|info| info.id.as_str()).unwrap_or_default().into());
        setup.set_return_name(match app {
            Some(info) if running.is_none() => format!("{}, once it runs", info.name).into(),
            Some(info) => info.name.as_str().into(),
            None => PAGES[page].1.into(),
        });
        let pages = PAGES.iter().map(|(id, name)| ReturnPlace { id: (*id).into(), name: (*name).into() });
        let apps = state.infos.iter().filter(|info| !matches!(info.status, AppStatus::NeedsReview | AppStatus::Unsupported));
        let apps = apps.map(|info| ReturnPlace { id: format!("app:{}", info.id).into(), name: info.name.as_str().into() });
        setup.set_return_places(ModelRc::new(VecModel::from_iter(pages.chain(apps))));
    }

    fn entry(&self, info: &AppInfo) -> AppEntry {
        let (status, words) = match info.status {
            AppStatus::NeedsReview => ("needs-review", "Needs your permission"),
            AppStatus::Running => ("running", "Running"),
            AppStatus::Stopped => ("stopped", "Not running"),
            AppStatus::Crashed => ("crashed", "Keeps stopping"),
            AppStatus::Unsupported => ("unsupported", "Not for this device"),
        };
        AppEntry {
            id: info.id.as_str().into(),
            name: info.name.as_str().into(),
            version: info.version.as_str().into(),
            description: info.description.as_str().into(),
            icon: if info.icon.is_empty() { None } else { self.album.get(&info.icon, ICON_SIZE) }.unwrap_or_default(),
            status: status.into(),
            status_text: words.into(),
            permissions: ModelRc::new(VecModel::from_iter(info.permissions.iter().map(|permission| SharedString::from(permission.describe())))),
            widgets: info.widgets.len() as i32,
            show_widgets: info.show_widgets,
            full_screen: info.display.full_screen,
            // Questions and errors need the way out.
            title_bar: info.display.title_bar || info.status != AppStatus::Running,
            has_settings: self.state.borrow().roots.contains_key(&(info.id.clone(), SETTINGS_VIEW.into())),
        }
    }

    pub fn show_view(self: &Rc<Self>, app: String, view: String, root: Option<Node>) {
        let place = (app, view);
        let shows = root.is_some();
        let had = {
            let mut state = self.state.borrow_mut();
            let had = state.roots.contains_key(&place);
            match root {
                Some(root) => drop(state.roots.insert(place.clone(), root)),
                None => drop(state.roots.remove(&place)),
            }
            had
        };
        if place.1 == SETTINGS_VIEW && had != shows {
            self.show_entries();
        }
        // Where only the parts change, the window keeps everything else, and with it a finger that is on a slider.
        if !(had && shows) || !self.arrange_shown(&place) {
            self.show_views();
        }
    }

    pub fn set_properties(&self, app: String, global: String, values: serde_json::Map<String, Value>) {
        let mut state = self.state.borrow_mut();
        for ((owner, _), (_, _, embedded)) in &state.embedded {
            if let (true, Embedded::Ready(frame)) = (*owner == app, embedded) {
                frame.set_properties(&global, &values);
            }
        }
        state.properties.entry(app).or_default().entry(global).or_default().extend(values);
    }

    pub fn ask(&self, app: String, dialog: DialogRequest) {
        let mut state = self.state.borrow_mut();
        // A display that connects again hears of it a second time.
        if !state.questions.iter().any(|question| matches!(question, Question::App(owner, known) if *owner == app && known.id == dialog.id)) {
            if dialog.alert {
                state.questions.push_front(Question::App(app, dialog));
            } else {
                state.questions.push_back(Question::App(app, dialog));
            }
        }
        drop(state);
        self.show_question();
    }

    pub fn close_dialog(&self, app: &str, dialog: u64) {
        self.state.borrow_mut().questions.retain(|question| !matches!(question, Question::App(owner, known) if owner == app && known.id == dialog));
        self.show_question();
    }

    /// Without the service, no app runs.
    pub fn clear(self: &Rc<Self>) {
        {
            let mut state = self.state.borrow_mut();
            state.open.clear();
            state.questions.clear();
        }
        self.show_question();
        self.show_list(Vec::new());
    }

    pub fn set_look(&self, look: Look) {
        for (_, _, embedded) in self.state.borrow().embedded.values() {
            if let Embedded::Ready(frame) = embedded {
                frame.set_look(look.clone());
            }
        }
        *self.look.borrow_mut() = Some(look);
    }

    // What someone does

    /// Without an app, the icons of all.
    pub fn open(self: &Rc<Self>, app: &str) {
        self.screen(|screen| {
            let entry = screen.get_items().iter().find(|entry| entry.id == app);
            screen.set_full_screen(entry.as_ref().is_some_and(|entry| entry.full_screen));
            screen.set_current(entry.clone().unwrap_or_default());
            if entry.is_some()
                && let Some(ui) = self.ui.upgrade()
            {
                ui.set_page(APPS_PAGE);
            }
        });
        self.show_views();
        self.follow_views();
    }

    fn open_settings(&self, app: &str) {
        self.screen(|screen| screen.set_settings_entry(screen.get_items().iter().find(|entry| entry.id == app).unwrap_or_default()));
        self.show_views();
        self.follow_views();
    }

    fn input(&self, (app, view): Place, id: String, value: Value) {
        self.send(&app, AppCommand::Input { view, id, value });
    }

    /// Shows the new state at once. The app has the last word with its next view.
    fn change(self: &Rc<Self>, place: Place, id: String, value: Value, change: impl Fn(&mut Node)) {
        if let Some(root) = self.state.borrow_mut().roots.get_mut(&place) {
            root.visit(&mut |node| {
                if node.id == id {
                    change(node);
                }
            });
        }
        self.arrange_shown(&place);
        self.input(place, id, value);
    }

    fn type_into(&self, place: Place, id: String) {
        let mut state = self.state.borrow_mut();
        let mut field = None;
        if let Some(root) = state.roots.get_mut(&place) {
            root.visit(&mut |node| {
                if node.kind == Kind::TextField && node.id == id {
                    field = Some(Field { label: node.detail.clone(), value: node.text.clone(), password: node.style == "password" });
                }
            });
        }
        if let Some(field) = field {
            state.questions.push_front(Question::Field(place, id, field));
            drop(state);
            self.show_question();
        }
    }

    fn answer(self: &Rc<Self>, button: &str, text: &str) {
        let question = self.state.borrow_mut().questions.pop_front();
        match question {
            Some(Question::App(app, dialog)) => self.send(&app, AppCommand::Answer { dialog: dialog.id, button: button.to_owned(), text: if button.is_empty() { String::new() } else { text.to_owned() } }),
            Some(Question::Field(place, id, _)) if !button.is_empty() => self.change(place, id, json!(text), |node| node.text = text.to_owned()),
            Some(Question::Uninstall(app)) if !button.is_empty() && button != KEEP => self.send(&app, AppCommand::Uninstall),
            Some(Question::Sound) if !button.is_empty() => {
                let asked = self.daemon.send(&Request::ChooseSound { path: text.to_owned() });
                if let Some(ui) = self.ui.upgrade() {
                    ui.global::<Sounds>().set_upload_problem(if asked { "" } else { "The service rosebush has stopped or is still starting." }.into());
                }
            }
            Some(Question::DataFolder) if !button.is_empty() => self.state.borrow_mut().questions.push_front(Question::MoveData(text.to_owned())),
            Some(Question::MoveData(folder)) if !button.is_empty() && button != KEEP => {
                let asked = self.daemon.send(&Request::MoveData { folder });
                if let Some(ui) = self.ui.upgrade() {
                    ui.global::<Setup>().set_data_note(if asked { "Moving everything…" } else { "The service rosebush has stopped or is still starting." }.into());
                }
            }
            _ => {}
        }
        self.state.borrow_mut().folder = None;
        self.show_question();
    }

    /// Opens a folder in the panel that asks for a file.
    fn browse(&self, folder: PathBuf) {
        let mut state = self.state.borrow_mut();
        let Some(extensions) = state.questions.front().and_then(Question::files) else { return };
        let listed = files::list(&folder, extensions.as_deref());
        let asks_folder = extensions.is_none();
        let (rows, note) = match listed {
            Ok((rows, false)) if rows.is_empty() => (rows, if asks_folder { "No folders in here" } else { "Nothing in here that fits" }.to_owned()),
            Ok((rows, more)) => (rows, if more { "There is more than fits here".to_owned() } else { String::new() }),
            Err(error) => (Vec::new(), format!("Rosebush cannot open this folder: {error}")),
        };
        let rows = rows.into_iter().map(|row| FileRow {
            path: folder.join(&row.name).to_string_lossy().as_ref().into(),
            detail: if row.is_folder { String::new() } else { files::size(row.size) }.into(),
            name: row.name.into(),
            is_folder: row.is_folder,
        });
        let shared = rosebush_protocol::apps::shared_folder(&rosebush_protocol::data_directory());
        let places = [(!asks_folder).then_some(("Shared files", shared)), files::home().map(|home| ("Home", home)), Some(("This computer", PathBuf::from("/")))];
        let places = places.into_iter().flatten().map(|(name, path)| FilePlace { name: name.into(), path: path.to_string_lossy().as_ref().into() });
        self.screen(|screen| {
            screen.set_files(ModelRc::new(VecModel::from_iter(rows)));
            screen.set_files_note(note.into());
            screen.set_places(ModelRc::new(VecModel::from_iter(places)));
            screen.set_parent_folder(folder.parent().map(|parent| parent.to_string_lossy().as_ref().into()).unwrap_or_default());
            screen.set_folder_name(files::short(&folder).into());
            screen.set_folder(folder.to_string_lossy().as_ref().into());
        });
        state.folder = Some(folder);
    }

    fn show_question(&self) {
        let start = {
            let state = self.state.borrow();
            let shared = || rosebush_protocol::apps::shared_folder(&rosebush_protocol::data_directory());
            state.questions.front().and_then(Question::files).map(|extensions| {
                state.folder.clone().unwrap_or_else(|| if extensions.is_some() { shared() } else { files::home().unwrap_or_else(|| "/".into()) })
            })
        };
        if let Some(folder) = start {
            self.browse(folder);
        }
        let state = self.state.borrow();
        let name = |app: &str| SharedString::from(state.infos.iter().find(|info| info.id == app).map_or("", |info| &info.name));
        let list = |buttons: Vec<String>| ModelRc::new(VecModel::from_iter(buttons.into_iter().map(SharedString::from)));
        let dialog = match state.questions.front() {
            None => AppDialog::default(),
            Some(Question::App(app, dialog)) => {
                let field = dialog.field.clone().unwrap_or_default();
                AppDialog {
                    open: true,
                    app: name(app),
                    title: dialog.title.as_str().into(),
                    text: dialog.text.as_str().into(),
                    buttons: list(dialog.buttons.clone()),
                    has_field: dialog.field.is_some(),
                    label: field.label.into(),
                    value: field.value.into(),
                    password: field.password,
                    has_time: dialog.time.is_some(),
                    hour: dialog.time.unwrap_or_default().hour.into(),
                    minute: dialog.time.unwrap_or_default().minute.into(),
                    asks_file: dialog.file.is_some(),
                    asks_folder: false,
                    alert: dialog.alert,
                    code: qr::code(&dialog.qr).unwrap_or_default(),
                    code_text: dialog.qr.as_str().into(),
                }
            }
            Some(Question::Uninstall(app)) => AppDialog {
                open: true,
                title: format!("Uninstall {}?", name(app)).into(),
                text: "Everything that it has saved goes too.".into(),
                buttons: list(vec!["Uninstall".into(), KEEP.into()]),
                ..Default::default()
            },
            Some(Question::Sound) => AppDialog { open: true, title: "Notification sound".into(), buttons: list(vec!["Use this sound".into()]), asks_file: true, ..Default::default() },
            Some(Question::DataFolder) => AppDialog {
                open: true,
                title: "Where should Rosebush keep its data?".into(),
                buttons: list(vec!["Use this folder".into()]),
                asks_folder: true,
                ..Default::default()
            },
            Some(Question::MoveData(folder)) => {
                let target = if folder.is_empty() { rosebush_protocol::home_directory() } else { Path::new(folder).join("Rosebush") };
                AppDialog {
                    open: true,
                    title: "Move all data?".into(),
                    text: format!(
                        "Everything moves to {}: settings, apps and shared files. Voice, music and apps stop for a moment.{}",
                        files::short(&target),
                        if folder.is_empty() { "" } else { "\nIt includes the access token for Home Assistant, so use a disk that stays connected and that only you can get at." }
                    )
                    .into(),
                    buttons: list(vec!["Move".into(), KEEP.into()]),
                    ..Default::default()
                }
            }
            Some(Question::Field((app, _), _, field)) => AppDialog {
                open: true,
                app: name(app),
                title: if field.label.is_empty() { "Type a text".into() } else { field.label.as_str().into() },
                buttons: list(vec!["OK".into()]),
                has_field: true,
                label: field.label.as_str().into(),
                value: field.value.as_str().into(),
                password: field.password,
                ..Default::default()
            },
        };
        self.screen(|screen| {
            // The next question has to start with a panel of its own, or it would keep the last text.
            screen.set_dialog(AppDialog::default());
            if dialog.open {
                screen.set_dialog(dialog);
            }
        });
    }

    // Views

    /// The room for the open app. It stays the same when the app stops: another size would open the app again, which starts it.
    fn page_size(&self, screen: &Screen) -> (f32, f32) {
        let ((width, height), title_bar) = if screen.get_full_screen() { (FULL_SCREEN, FULL_SCREEN_TITLE_BAR) } else { (PAGE, TITLE_BAR) };
        let current = screen.get_current().id;
        let has_title_bar = self.state.borrow().infos.iter().find(|info| info.id == current.as_str()).is_none_or(|info| info.display.title_bar);
        (width, if has_title_bar { height } else { height + title_bar })
    }

    fn size(&self, (app, view): &Place, screen: &Screen) -> Option<(f32, f32)> {
        if view == MAIN_VIEW {
            return (screen.get_current().id == app).then(|| self.page_size(screen));
        }
        if view == SETTINGS_VIEW {
            return (screen.get_settings_entry().id == app).then_some(SETTINGS);
        }
        let state = self.state.borrow();
        let info = state.infos.iter().find(|info| info.id == *app)?;
        info.widgets.iter().find(|widget| widget.id == *view).map(|widget| (widget_width(widget.size), WIDGET_HEIGHT))
    }

    /// Puts the parts into the model that the window already has. Returns whether it has one, and the view needs nothing else.
    fn arrange_shown(&self, place: &Place) -> bool {
        let Some(ui) = self.ui.upgrade() else { return false };
        let screen = ui.global::<Screen>();
        let Some(size) = self.size(place, &screen) else { return true };
        let before = self.state.borrow().nodes.get(place).map(|nodes| nodes.row_count());
        let content = self.content(place, size);
        if content.embedded || !content.message.is_empty() || before.is_none() {
            return false;
        }
        if place.1 == MAIN_VIEW {
            if screen.get_screen().app != place.0.as_str() {
                return false;
            }
            screen.set_screen(content);
            return true;
        }
        if place.1 == SETTINGS_VIEW {
            if screen.get_settings().app != place.0.as_str() {
                return false;
            }
            screen.set_settings(content);
            return true;
        }
        let widgets = screen.get_widgets();
        let Some(index) = widgets.iter().position(|widget| widget.content.app == place.0.as_str() && widget.content.view == place.1.as_str()) else { return false };
        let widget = widgets.row_data(index).unwrap_or_default();
        widgets.set_row_data(index, AppWidget { content, ..widget });
        true
    }

    fn content(&self, place: &Place, (width, height): (f32, f32)) -> AppView {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let mut content = AppView { app: place.0.as_str().into(), view: place.1.as_str().into(), ..Default::default() };
        match state.embedded.get(place) {
            Some((_, _, Embedded::Ready(frame))) => {
                (content.embedded, content.component) = (true, frame.factory());
                return content;
            }
            Some((_, _, Embedded::Compiling)) => {
                content.message = "One moment…".into();
                return content;
            }
            Some((_, _, Embedded::Failed(error))) => {
                content.message = format!("This app's Slint files have a mistake.\n{error}").into();
                return content;
            }
            None => {}
        }
        self.videos.take(place, state.roots.get(place));
        let Some(root) = state.roots.get(place) else {
            self.videos.refresh();
            content.message = match place.1.as_str() {
                MAIN_VIEW => "This app has nothing to show yet.",
                SETTINGS_VIEW => "Its settings are here while the app runs.",
                _ => "",
            }
            .into();
            return content;
        };
        // A card as the root of a widget is the widget itself.
        let padding = match place.1.as_str() {
            MAIN_VIEW => PAGE_PADDING,
            SETTINGS_VIEW => SETTINGS_PADDING,
            _ if root.kind == Kind::Card => 0.,
            _ => WIDGET_PADDING,
        };
        let (mut rows, needed) = layout::arrange(root, width, height, padding, &self.album);
        for row in rows.iter_mut().filter(|row| row.kind == "video") {
            row.video = self.videos.slot(place, &row.id, (row.width, row.height));
        }
        self.videos.refresh();
        let nodes = state.nodes.entry(place.clone()).or_default();
        update(nodes, rows);
        (content.nodes, content.nodes_height) = (ModelRc::from(nodes.clone()), needed);
        content
    }

    /// Draws the open app, its settings and the widgets anew.
    fn show_views(&self) {
        self.screen(|screen| {
            let current = String::from(screen.get_current().id);
            let content = if current.is_empty() { AppView::default() } else { self.content(&(current, MAIN_VIEW.into()), self.page_size(screen)) };
            screen.set_screen(content);
            let own_settings = String::from(screen.get_settings_entry().id);
            screen.set_settings(if own_settings.is_empty() { AppView::default() } else { self.content(&(own_settings, SETTINGS_VIEW.into()), SETTINGS) });

            let mut widgets = Vec::new();
            let (mut column, mut row) = (0, 0);
            for (place, title, size) in self.shown_widgets() {
                let columns = columns(size);
                if column + columns > 3 {
                    (column, row) = (0, row + 1);
                }
                let content = self.content(&place, (widget_width(size), WIDGET_HEIGHT));
                let (x, y) = (column as f32 * (widget_width(WidgetSize::Small) + WIDGET_GAP), row as f32 * (WIDGET_HEIGHT + WIDGET_GAP));
                widgets.push(AppWidget { x, y, width: widget_width(size), title: title.into(), content });
                column += columns;
            }
            screen.set_widgets_height(if widgets.is_empty() { 0. } else { (row + 1) as f32 * (WIDGET_HEIGHT + WIDGET_GAP) });
            screen.set_widgets(ModelRc::new(VecModel::from(widgets)));
        });
    }

    fn shown_widgets(&self) -> Vec<(Place, String, WidgetSize)> {
        let state = self.state.borrow();
        let shown = state.infos.iter().filter(|info| info.show_widgets && info.status == AppStatus::Running);
        shown.flat_map(|info| info.widgets.iter().map(|widget| ((info.id.clone(), widget.id.clone()), format!("{} {}", info.name, widget.name), widget.size))).collect()
    }

    /// Tells the apps which of their views someone sees now.
    fn follow_views(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let screen = ui.global::<Screen>();
        let mut open = BTreeMap::new();
        if screen.get_on_home() {
            open.extend(self.shown_widgets().into_iter().map(|(place, _, size)| (place, (widget_width(size), WIDGET_HEIGHT))));
        }
        let current = screen.get_current().id;
        if screen.get_on_page() && !current.is_empty() {
            open.insert((current.into(), MAIN_VIEW.into()), self.page_size(&screen));
        }
        let own_settings = screen.get_settings_entry().id;
        if screen.get_on_settings() && !own_settings.is_empty() {
            open.insert((own_settings.into(), SETTINGS_VIEW.into()), SETTINGS);
        }
        let before = std::mem::replace(&mut self.state.borrow_mut().open, open.clone());
        self.videos.follow(open.keys().cloned().collect(), |place| self.state.borrow().roots.contains_key(place));
        for ((app, view), _) in before.iter().filter(|(place, _)| !open.contains_key(*place)) {
            self.send(app, AppCommand::Closed { view: view.clone() });
        }
        for (place, (width, height)) in open {
            if before.get(&place) != Some(&(width, height)) {
                if before.contains_key(&place) {
                    // Another size, so its parts move.
                    self.show_views();
                }
                self.send(&place.0, AppCommand::Opened { view: place.1, width, height });
            }
        }
    }

    // Slint files

    fn compile_views(self: &Rc<Self>) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let wanted: Vec<_> = state.infos.iter().flat_map(|info| info.views.iter().map(|(name, view)| ((info.id.clone(), name.clone()), view.clone()))).collect();
        state.embedded.retain(|place, _| wanted.iter().any(|(wanted, _)| wanted == place));
        for (place, view) in wanted {
            let time = modified(&view.file);
            if state.embedded.get(&place).is_some_and(|(known, at, _)| (known, at) == (&view, &time)) {
                continue;
            }
            state.embedded.insert(place.clone(), (view.clone(), time, Embedded::Compiling));
            // It comes back through this thread's own copy of `Apps`.
            let window = self.ui.clone();
            THIS.with_borrow_mut(|apps| *apps = Rc::downgrade(self));
            thread::spawn(move || {
                let compiled = embed::compile(&view);
                let _ = window.upgrade_in_event_loop(move |_| {
                    if let Some(apps) = THIS.with_borrow(std::rc::Weak::upgrade) {
                        apps.take_compiled(place, &view, time, compiled);
                    }
                });
            });
        }
    }

    fn take_compiled(self: &Rc<Self>, place: Place, view: &SlintView, time: Option<SystemTime>, compiled: Result<slint_interpreter::SendableCompilationResult, String>) {
        {
            let mut state = self.state.borrow_mut();
            let properties = state.properties.get(&place.0).cloned().unwrap_or_default();
            // Another version may have come meanwhile.
            let Some((_, _, embedded)) = state.embedded.get_mut(&place).filter(|(known, at, _)| known == view && *at == time) else { return };
            let look = self.look.borrow().clone();
            let frame = compiled.and_then(|compiled| {
                let (apps, owner) = (Rc::downgrade(self), place.clone());
                let tell = move |id, value| {
                    if let Some(apps) = apps.upgrade() {
                        apps.input(owner.clone(), id, value);
                    }
                };
                look.and_then(|look| Frame::new(compiled, look, properties, tell)).ok_or_else(|| "Its component is missing".to_owned())
            });
            *embedded = match frame {
                Ok(frame) => Embedded::Ready(frame),
                Err(error) => {
                    log::error!("{}: {error}", view.file);
                    Embedded::Failed(error)
                }
            };
        }
        self.show_views();
    }
}

thread_local! {
    /// For the threads that compile, which cannot hold it themselves.
    static THIS: RefCell<std::rc::Weak<Apps>> = const { RefCell::new(std::rc::Weak::new()) };
}

fn columns(size: WidgetSize) -> usize {
    match size {
        WidgetSize::Small => 1,
        WidgetSize::Medium => 2,
        WidgetSize::Large => 3,
    }
}

fn widget_width(size: WidgetSize) -> f32 {
    let columns = columns(size) as f32;
    (PAGE.0 - 2. * WIDGET_GAP) / 3. * columns + WIDGET_GAP * (columns - 1.)
}

/// Changes only the rows that differ.
fn update(nodes: &VecModel<AppNode>, rows: Vec<AppNode>) {
    while nodes.row_count() > rows.len() {
        nodes.remove(nodes.row_count() - 1);
    }
    for (index, row) in rows.into_iter().enumerate() {
        match nodes.row_data(index) {
            None => nodes.push(row),
            Some(old) if old != row => nodes.set_row_data(index, row),
            Some(_) => {}
        }
    }
}
