//! Pages for the browser of a phone, which gets there by scanning a code on the display. Rosebush has one that takes a file,
//! and apps bring their own. A page has an address that nobody can guess, and is there only while it is needed.
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::net::UdpSocket;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const POLL: Duration = Duration::from_millis(200);
const FORM: &str = include_str!("pages/file.html");
const STYLE: &str = include_str!("pages/rosebush.css");
const SCRIPT: &str = include_str!("pages/rosebush.js");
const MAX_NAME: usize = 100;
/// It has to fit into one message to an app.
const MAX_DATA: u64 = 1024 * 1024;
const CLOSED: &str = "This page is closed. Scan the code on the display again.";

/// What a browser gets.
pub enum Content {
    /// Rosebush's own page, which sends one file. Of these kinds, such as "mp3", or of any if there are none.
    File { title: String, text: String, extensions: Vec<String> },
    /// This file, and the others in its folder if there is a folder.
    Site { page: PathBuf, folder: Option<PathBuf> },
}

/// What a browser sent.
pub enum Sent {
    Data(Value),
    /// The name is only for showing. The file is gone after the answer, unless someone has moved it.
    File { name: String, path: PathBuf, size: u64 },
}

type Take = dyn Fn(Sent) -> Result<Value, String> + Send + Sync;

pub struct Plan {
    pub content: Content,
    pub max_bytes: u64,
    /// Where files arrive.
    pub incoming: PathBuf,
    /// It closes when nobody has used it for this long.
    pub patience: Duration,
    /// The answer goes back to the browser.
    pub take: Box<Take>,
    /// Called when it has closed by itself, but not after a drop.
    pub ended: Box<dyn Fn() + Send + Sync>,
}

struct Route {
    plan: Plan,
    used: Mutex<Instant>,
}

#[derive(Default)]
struct State {
    /// By their secrets.
    routes: HashMap<String, Arc<Route>>,
    /// While the server runs.
    port: Option<u16>,
}

/// All pages share one port, which is open only while there are any.
pub struct Pages {
    port: u16,
    state: Arc<Mutex<State>>,
}

/// Dropping this closes the page.
pub struct Page {
    pub address: String,
    secret: String,
    state: Arc<Mutex<State>>,
}

impl Drop for Page {
    fn drop(&mut self) {
        // In a statement of its own, because a route can own more pages.
        let route = self.state.lock().unwrap().routes.remove(&self.secret);
        drop(route);
    }
}

impl Page {
    /// Whether it has closed by itself.
    pub fn is_over(&self) -> bool {
        !self.state.lock().unwrap().routes.contains_key(&self.secret)
    }
}

impl Pages {
    pub fn new(port: u16) -> Self {
        Self { port, state: Arc::default() }
    }

    pub fn open(&self, plan: Plan) -> Result<Page, String> {
        let host = own_address().ok_or("This display is not connected to a network")?;
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let mut state = self.state.lock().unwrap();
        let port = match state.port {
            Some(port) => port,
            None => {
                let server = listen(self.port)?;
                let port = server.server_addr().to_ip().map_or(self.port, |address| address.port());
                state.port = Some(port);
                let shared = self.state.clone();
                thread::spawn(move || serve(server, &shared));
                port
            }
        };
        state.routes.insert(secret.clone(), Arc::new(Route { plan, used: Mutex::new(Instant::now()) }));
        Ok(Page { address: format!("http://{host}:{port}/{secret}/"), secret, state: self.state.clone() })
    }
}

/// Ends when the last page has closed.
fn serve(server: Server, state: &Mutex<State>) {
    loop {
        let request = server.recv_timeout(POLL);
        let mut state = state.lock().unwrap();
        let over: Vec<_> = state.routes.iter().filter(|(_, route)| route.used.lock().unwrap().elapsed() > route.plan.patience).map(|(secret, _)| secret.clone()).collect();
        let over: Vec<_> = over.iter().filter_map(|secret| state.routes.remove(secret)).collect();
        if !over.is_empty() {
            // Not in this thread, which holds the lock.
            thread::spawn(move || over.iter().for_each(|route| (route.plan.ended)()));
        }
        if let Ok(Some(request)) = request {
            let secret = request.url().trim_start_matches('/').split(['/', '?']).next().unwrap_or_default();
            let route = state.routes.get(secret).cloned();
            // In its own thread, because a phone can leave in the middle of a file.
            thread::spawn(move || match route {
                Some(route) => answer(request, &route),
                None => respond(request, 404, "text/plain; charset=utf-8", CLOSED),
            });
        }
        if state.routes.is_empty() {
            state.port = None;
            // Before anyone can open the next one.
            drop(server);
            return;
        }
    }
}

/// The port can take a moment to become free.
fn listen(port: u16) -> Result<Server, String> {
    let mut result = Server::http(("0.0.0.0", port));
    for _ in 0..10 {
        if result.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        result = Server::http(("0.0.0.0", port));
    }
    result.map_err(|error| format!("Could not open a page for the phone: {error}"))
}

/// This device's address on its network. Connecting a UDP socket sends nothing; it only picks the route.
fn own_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn answer(mut request: Request, route: &Route) {
    let touch = || *route.used.lock().unwrap() = Instant::now();
    touch();
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let Some((_, rest)) = path.trim_start_matches('/').split_once('/') else {
        // Without the slash, the names in the page would lead elsewhere.
        let response = Response::empty(301).with_header(header("Location", &format!("{path}/")));
        return drop(request.respond(response));
    };
    match (request.method(), rest) {
        (Method::Get, _) => get(request, route, &decode(rest)),
        (Method::Post, "send") => {
            let mut data = Vec::new();
            let read = request.as_reader().take(MAX_DATA + 1).read_to_end(&mut data);
            let sent = match read {
                Err(error) => Err(format!("The data did not arrive: {error}")),
                Ok(_) if data.len() as u64 > MAX_DATA => Err("This is more than 1 MB.".into()),
                Ok(_) => serde_json::from_slice(&data).map_err(|error| format!("This is not JSON: {error}")),
            };
            reply(request, sent.and_then(|data| (route.plan.take)(Sent::Data(data))));
        }
        (Method::Post, "file") => {
            let name = query.split('&').find_map(|part| part.strip_prefix("name=")).unwrap_or_default();
            let result = take_file(&mut request, route, clean_name(name), &touch);
            reply(request, result);
        }
        _ => respond(request, 405, "text/plain", "Not allowed"),
    }
    touch();
}

fn get(request: Request, route: &Route, name: &str) {
    let found = match (name, &route.plan.content) {
        ("rosebush.css", _) => return respond(request, 200, "text/css; charset=utf-8", STYLE),
        ("rosebush.js", _) => return respond(request, 200, "text/javascript; charset=utf-8", SCRIPT),
        ("", Content::File { title, text, extensions }) => return respond(request, 200, "text/html; charset=utf-8", &form(title, text, extensions, route.plan.max_bytes)),
        ("", Content::Site { page, .. }) => Some(page.clone()),
        (name, Content::Site { folder: Some(folder), .. }) => find(folder, name),
        _ => None,
    };
    let Some((path, file)) = found.and_then(|path| Some((path.clone(), fs::File::open(path).ok()?))) else {
        return respond(request, 404, "text/plain; charset=utf-8", "There is no such file.");
    };
    let mut response = Response::from_file(file);
    for header in headers(kind(&path)) {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

/// Nothing hidden, and nothing outside of the folder.
fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let folder = folder.canonicalize().ok()?;
    let file = folder.join(name).canonicalize().ok()?;
    let inside = file.strip_prefix(&folder).ok()?;
    (file.is_file() && inside.components().all(|part| !part.as_os_str().to_string_lossy().starts_with('.'))).then_some(file)
}

fn take_file(request: &mut Request, route: &Route, name: String, touch: &dyn Fn()) -> Result<Value, String> {
    let limit = route.plan.max_bytes;
    let too_big = || format!("This file is larger than {} MB.", limit / (1024 * 1024));
    if request.body_length().is_some_and(|length| length as u64 > limit) {
        return Err(too_big());
    }
    let failed = |error: std::io::Error| format!("The file did not arrive: {error}");
    DirBuilder::new().recursive(true).mode(0o700).create(&route.plan.incoming).map_err(failed)?;
    let arriving = Arriving(route.plan.incoming.join(uuid::Uuid::new_v4().simple().to_string()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&arriving.0).map_err(failed)?;
    let (mut size, mut block, expected) = (0, vec![0; 64 * 1024], request.body_length());
    loop {
        let count = request.as_reader().read(&mut block).map_err(failed)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > limit {
            return Err(too_big());
        }
        file.write_all(&block[..count]).map_err(failed)?;
        // A big one can take longer than the page would stay.
        touch();
    }
    if expected.is_some_and(|expected| expected as u64 != size) {
        return Err("The file did not arrive completely.".into());
    }
    drop(file);
    (route.plan.take)(Sent::File { name, path: arriving.0.clone(), size })
}

/// Removes the file, if it is still there.
struct Arriving(PathBuf);

impl Drop for Arriving {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn form(title: &str, text: &str, extensions: &[String], max_bytes: u64) -> String {
    let accept: Vec<_> = extensions.iter().map(|extension| format!(".{}", extension.trim_start_matches('.'))).collect();
    // The texts go last, so that nothing in them is taken for a placeholder.
    let page = FORM.replace("{accept}", &escape(&accept.join(","))).replace("{max}", &max_bytes.to_string());
    let (start, end) = page.split_once("{text}").expect("the page has a place for the text");
    format!("{}{}{}", start.replace("{title}", &escape(title)), escape(text), end)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn kind(path: &Path) -> &'static str {
    match path.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("these headers are valid")
}

fn headers(kind: &str) -> [Header; 4] {
    [header("Content-Type", kind), header("Cache-Control", "no-store"), header("Referrer-Policy", "no-referrer"), header("X-Content-Type-Options", "nosniff")]
}

fn reply(request: Request, result: Result<Value, String>) {
    match result {
        Ok(value) => respond(request, 200, "application/json", &json!(value).to_string()),
        Err(error) => respond(request, 400, "text/plain; charset=utf-8", &error),
    }
}

fn respond(request: Request, status: u16, kind: &str, text: &str) {
    let mut response = Response::from_string(text).with_status_code(status);
    for header in headers(kind) {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

fn decode(encoded: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = encoded.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = tail.get(..2).filter(|_| *first == b'%').and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        bytes.push(hex.unwrap_or(*first));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Without folders, and safe as the name of a file. The end stays, because it says what is in the file.
fn clean_name(encoded: &str) -> String {
    let name: String = decode(encoded).chars().map(|letter| if letter == '/' || letter == '\\' { ' ' } else { letter }).filter(|letter| !letter.is_control()).collect();
    let name = name.trim_start_matches(|letter: char| letter == '.' || letter.is_whitespace()).trim_end();
    let count = name.chars().count();
    if count > MAX_NAME {
        let end = name.rsplit_once('.').map(|(_, end)| format!(".{end}")).filter(|end| end.chars().count() <= 10).unwrap_or_default();
        return name.chars().take(MAX_NAME - end.chars().count()).collect::<String>() + &end;
    }
    if name.is_empty() { "File".into() } else { name.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn plan(incoming: &Path, content: Content, take: impl Fn(Sent) -> Result<Value, String> + Send + Sync + 'static) -> Plan {
        Plan { content, max_bytes: 1024 * 1024, incoming: incoming.to_owned(), patience: Duration::from_secs(60), take: Box::new(take), ended: Box::new(|| {}) }
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rosebush-pages-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn takes_files_at_a_secret_address() {
        let incoming = folder("files");
        let (sender, files) = mpsc::channel();
        let sender = Mutex::new(sender);
        let content = Content::File { title: "A <sound>".into(), text: "Up to {max}".into(), extensions: vec!["mp3".into()] };
        let page = Pages::new(0)
            .open(plan(&incoming, content, move |sent| {
                let Sent::File { name, path, size } = sent else { return Err("No file".into()) };
                let content = fs::read(path).unwrap();
                if content == b"noise" {
                    return Err("No sound".into());
                }
                sender.lock().unwrap().send((name, content, size)).unwrap();
                Ok(json!({"saved": true}))
            }))
            .unwrap();
        let client = reqwest::blocking::Client::new();
        let root = page.address.trim_end_matches('/').rsplit_once('/').unwrap().0;
        assert_eq!(client.get(format!("{root}/")).send().unwrap().status(), 404);
        assert_eq!(client.post(format!("{root}/guess/file?name=a")).body("sound").send().unwrap().status(), 404);
        let html = client.get(page.address.trim_end_matches('/')).send().unwrap().text().unwrap();
        assert!(html.contains("A &lt;sound&gt;") && html.contains("Up to {max}") && html.contains("accept=\".mp3\""), "{html}");
        assert!(client.get(format!("{}rosebush.js", page.address)).send().unwrap().text().unwrap().contains("sendFile"));
        let post = |body: Vec<u8>| client.post(format!("{}file?name=Caf%C3%A9%20%0A../bell.mp3", page.address)).body(body).send().unwrap();
        let refused = post(b"noise".to_vec());
        assert_eq!((refused.status().as_u16(), refused.text().unwrap().as_str()), (400, "No sound"));
        assert_eq!(post(vec![0; 1024 * 1024 + 1]).status(), 400);
        let taken = post(b"sound".to_vec());
        assert_eq!((taken.status().as_u16(), taken.text().unwrap().as_str()), (200, "{\"saved\":true}"));
        assert_eq!(files.try_recv().unwrap(), ("Café .. bell.mp3".to_owned(), b"sound".to_vec(), 5));
        assert_eq!(fs::read_dir(&incoming).unwrap().count(), 0, "nothing is left over");
        fs::remove_dir_all(incoming).unwrap();
    }

    #[test]
    fn serves_a_folder_and_nothing_else() {
        let root = folder("site");
        fs::create_dir_all(root.join("web/img")).unwrap();
        for (name, text) in [("secret.txt", "no"), ("web/index.html", "<p>"), ("web/img/a b.svg", "<svg/>"), ("web/.hidden", "no")] {
            fs::write(root.join(name), text).unwrap();
        }
        std::os::unix::fs::symlink(root.join("secret.txt"), root.join("web/link.txt")).unwrap();
        let pages = Pages::new(0);
        let echo = |sent| if let Sent::Data(data) = sent { Ok(json!([data])) } else { Err("No".into()) };
        let site = pages.open(plan(&root, Content::Site { page: root.join("web/index.html"), folder: Some(root.join("web")) }, echo)).unwrap();
        let alone = pages.open(plan(&root, Content::Site { page: root.join("web/index.html"), folder: None }, echo)).unwrap();
        let client = reqwest::blocking::Client::new();
        let get = |page: &Page, name: &str| client.get(format!("{}{name}", page.address)).send().unwrap();
        assert_eq!(get(&site, "").text().unwrap(), "<p>");
        let picture = get(&site, "img/a%20b.svg");
        assert_eq!((picture.headers()["content-type"].to_str().unwrap(), picture.status().as_u16()), ("image/svg+xml", 200));
        for name in ["%2e%2e/secret.txt", "..%2Fsecret.txt", ".hidden", "link.txt", "img", "%2Fetc%2Fhosts"] {
            assert_eq!(get(&site, name).status(), 404, "{name}");
        }
        assert_eq!((get(&alone, "").status().as_u16(), get(&alone, "img/a%20b.svg").status().as_u16()), (200, 404));
        let send = |body: &'static str| client.post(format!("{}send", site.address)).body(body).send().unwrap();
        assert_eq!(send("{\"a\": 1}").text().unwrap(), "[{\"a\":1}]");
        assert_eq!(send("nonsense").status(), 400);
        // Closing one leaves the other.
        let address = site.address.clone();
        drop(site);
        assert_eq!(client.get(address).send().unwrap().status(), 404);
        assert_eq!(get(&alone, "").status(), 200);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn closes_when_nobody_uses_it() {
        let (sender, ended) = mpsc::channel();
        let sender = Mutex::new(sender);
        let content = Content::File { title: String::new(), text: String::new(), extensions: Vec::new() };
        let plan = Plan { patience: Duration::from_millis(100), ended: Box::new(move || sender.lock().unwrap().send(()).unwrap()), ..plan(Path::new("/nowhere"), content, |_| Ok(Value::Null)) };
        let page = Pages::new(0).open(plan).unwrap();
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(page.is_over());
    }

    #[test]
    fn closing_frees_the_port() {
        let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        for _ in 0..3 {
            let content = Content::File { title: String::new(), text: String::new(), extensions: Vec::new() };
            let page = Pages::new(port).open(plan(Path::new("/nowhere"), content, |_| Ok(Value::Null))).unwrap();
            assert!(page.address.contains(&format!(":{port}/")));
        }
    }

    #[test]
    fn odd_names_are_harmless() {
        assert_eq!(clean_name("%"), "%");
        assert_eq!(clean_name("%zz%4"), "%zz%4");
        assert_eq!(clean_name("%0A%20"), "File");
        assert_eq!(clean_name(".."), "File");
        assert_eq!(clean_name("..%2F.ssh"), "ssh".to_owned());
        let long = clean_name(&("é".repeat(200) + ".mp3"));
        assert!(long.chars().count() == MAX_NAME && long.ends_with(".mp3"));
    }
}
