//! A Python program that plays another device: takes commands as lines and reports as JSON lines.
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct Helper {
    child: Child,
    input: Mutex<ChildStdin>,
    pub seen: Arc<Mutex<Vec<Value>>>,
}

impl Helper {
    /// Runs a script from `examples/support` with the Python in `PYTHON`.
    pub fn start(script: &str, arguments: &[&str]) -> Self {
        let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
        let path = format!("{}/examples/support/{script}", env!("CARGO_MANIFEST_DIR"));
        let mut child = Command::new(python).arg(path).args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (input, output) = (Mutex::new(child.stdin.take().unwrap()), child.stdout.take().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (list, name) = (seen.clone(), script.trim_end_matches(".py").to_owned());
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                println!("  {name}: {line}");
                list.lock().unwrap().push(serde_json::from_str(&line).unwrap());
            }
        });
        Self { child, input, seen }
    }

    pub fn send(&self, line: &str) {
        writeln!(self.input.lock().unwrap(), "{line}").unwrap();
    }

    /// Removes everything up to the first report that has all of these values, and returns whether there is one.
    pub fn take(&self, wanted: &Value) -> bool {
        let mut seen = self.seen.lock().unwrap();
        let found = seen.iter().position(|report| wanted.as_object().unwrap().iter().all(|(key, value)| report[key] == *value));
        found.map(|index| seen.drain(..=index)).is_some()
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
