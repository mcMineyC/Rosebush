//! A page where a phone can hand over a notification sound. It exists only while the display shows its
//! QR code, at an address that nobody can guess.
use std::io::{Cursor, Read};
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(200);
const PAGE: &str = include_str!("upload.html");
const MAX_NAME: usize = 60;

/// Dropping this closes the page.
pub struct Upload {
    pub address: String,
    closed: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Upload {
    /// `accept` gets the file's name and content, or says what is wrong with it. The page closes after the
    /// first good file or after a while. `ended` is called when that happens, but not after a drop.
    pub fn start(port: u16, accept: impl Fn(String, Vec<u8>) -> Result<(), String> + Send + Sync + 'static, ended: impl FnOnce() + Send + 'static) -> Result<Self, String> {
        let host = own_address().ok_or("This display is not connected to a network")?;
        let server = open(port)?;
        let port = server.server_addr().to_ip().map_or(port, |address| address.port());
        let path = format!("/{}", uuid::Uuid::new_v4().simple());
        let address = format!("http://{host}:{port}{path}");
        let (closed, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (stop, over, accept) = (closed.clone(), done.clone(), Arc::new(accept));
        let thread = thread::spawn(move || {
            let end = Instant::now() + LIFETIME;
            while !stop.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed) && Instant::now() < end {
                if let Ok(Some(request)) = server.recv_timeout(POLL) {
                    // In its own thread, because a phone can leave in the middle of a file.
                    let (path, accept, done) = (path.clone(), accept.clone(), done.clone());
                    thread::spawn(move || {
                        if answer(request, &path, &*accept) {
                            done.store(true, Ordering::Relaxed);
                        }
                    });
                }
            }
            drop(server);
            done.store(true, Ordering::Relaxed);
            if !stop.load(Ordering::Relaxed) {
                // Not from this thread, which a drop waits for.
                thread::spawn(ended);
            }
        });
        Ok(Self { address, closed, over, thread: Some(thread) })
    }

    /// Whether the page has closed by itself.
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Relaxed)
    }
}

/// The port of a page that closed just now can take a moment to become free.
fn open(port: u16) -> Result<Server, String> {
    let mut result = Server::http(("0.0.0.0", port));
    for _ in 0..10 {
        if result.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        result = Server::http(("0.0.0.0", port));
    }
    result.map_err(|error| format!("Could not open the page for sounds: {error}"))
}

/// This device's address on its network. Connecting a UDP socket sends nothing; it only picks the route.
fn own_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

/// Returns whether a file was accepted.
fn answer(mut request: Request, path: &str, accept: &dyn Fn(String, Vec<u8>) -> Result<(), String>) -> bool {
    let url = request.url().to_owned();
    let (asked, query) = url.split_once('?').unwrap_or((&url, ""));
    if asked != path {
        respond(request, 404, "text/plain", "Not found");
        return false;
    }
    match request.method() {
        Method::Get => {
            respond(request, 200, "text/html; charset=utf-8", PAGE);
            false
        }
        Method::Post => {
            let mut sound = Vec::new();
            let read = request.as_reader().take(MAX_BYTES + 1).read_to_end(&mut sound);
            let result = match read {
                Err(error) => Err(format!("The file did not arrive: {error}")),
                Ok(_) if sound.len() as u64 > MAX_BYTES => Err("This file is larger than 10 MB.".into()),
                Ok(_) => accept(clean_name(query.strip_prefix("name=").unwrap_or_default()), sound),
            };
            let (status, text) = match &result {
                Ok(()) => (200, "Saved"),
                Err(error) => (400, error.as_str()),
            };
            respond(request, status, "text/plain; charset=utf-8", text);
            result.is_ok()
        }
        _ => {
            respond(request, 405, "text/plain", "Not allowed");
            false
        }
    }
}

fn respond(request: Request, status: u16, kind: &str, text: &str) {
    let header = |name: &str, value: &str| Header::from_bytes(name, value).expect("these headers are valid");
    let response = Response::new(status.into(), vec![header("Content-Type", kind), header("Cache-Control", "no-store"), header("Referrer-Policy", "no-referrer")], Cursor::new(text.as_bytes()), Some(text.len()), None);
    let _ = request.respond(response);
}

/// The name is only ever shown, never used as a path.
fn clean_name(encoded: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = encoded.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = tail.get(..2).filter(|_| *first == b'%').and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        bytes.push(hex.unwrap_or(*first));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    let name: String = String::from_utf8_lossy(&bytes).chars().filter(|letter| !letter.is_control()).take(MAX_NAME).collect();
    if name.trim().is_empty() { "Own sound".into() } else { name.trim().to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};

    #[test]
    fn takes_one_good_file_at_a_secret_address() {
        let files = Arc::new(Mutex::new(Vec::new()));
        let (list, (ended, end)) = (files.clone(), mpsc::channel());
        let accept = move |name: String, sound: Vec<u8>| {
            if sound == b"noise" {
                return Err("No sound".into());
            }
            list.lock().unwrap().push((name, sound));
            Ok(())
        };
        let upload = Upload::start(0, accept, move || ended.send(()).unwrap()).unwrap();
        let client = reqwest::blocking::Client::new();
        let (root, _) = upload.address.rsplit_once('/').unwrap();
        assert_eq!(client.get(format!("{root}/")).send().unwrap().status(), 404);
        assert_eq!(client.post(format!("{root}/guess?name=a")).body("sound").send().unwrap().status(), 404);
        assert!(client.get(&upload.address).send().unwrap().text().unwrap().contains("<input"));
        let post = |body: Vec<u8>| client.post(format!("{}?name=Caf%C3%A9%20%0A../bell.mp3", upload.address)).body(body).send().unwrap();
        let refused = post(b"noise".to_vec());
        assert_eq!((refused.status().as_u16(), refused.text().unwrap().as_str()), (400, "No sound"));
        assert_eq!(post(vec![0; MAX_BYTES as usize + 1]).status(), 400);
        assert_eq!(post(b"sound".to_vec()).status(), 200);
        end.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(*files.lock().unwrap(), [("Café ../bell.mp3".to_owned(), b"sound".to_vec())]);
    }

    #[test]
    fn closing_frees_the_port() {
        let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        for _ in 0..3 {
            let upload = Upload::start(port, |_, _| Ok(()), || panic!("dropped, not ended")).unwrap();
            assert!(upload.address.contains(&format!(":{port}/")));
        }
    }

    #[test]
    fn odd_names_are_harmless() {
        assert_eq!(clean_name("%"), "%");
        assert_eq!(clean_name("%zz%4"), "%zz%4");
        assert_eq!(clean_name("%0A%20"), "Own sound");
        assert_eq!(clean_name(&"é".repeat(100)).chars().count(), MAX_NAME);
    }
}
