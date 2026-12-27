use rosebud::{home_assistant::Client, settings::Settings};
use std::error::Error;
use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};

fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        None => {
            let _service = start_packaged_service();
            rosebud::run()
        }
        Some("configure") => configure(),
        Some(_) => Err("Usage: rosebud [configure]".into()),
    }
}

/// The Mac app and the AppImage bring the service along, in a folder where nothing else has it. Elsewhere it runs by itself.
/// It ends when its input closes, which happens however this program ends.
fn start_packaged_service() -> Option<Child> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    let service = program.parent()?.join("../libexec/rosebush").canonicalize().ok()?;
    if cfg!(target_os = "macos") {
        // Programs started from the Finder do not look where Homebrew puts ffmpeg.
        let path = std::env::var("PATH").unwrap_or_default();
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin")) };
    }
    // If one runs already, this one says so and ends, and the display uses the other.
    match Command::new(&service).arg("--with-display").stdin(Stdio::piped()).spawn() {
        Ok(child) => Some(child),
        Err(error) => {
            eprintln!("Could not start {}: {error}", service.display());
            None
        }
    }
}

/// Asks for the Home Assistant address and token, so nobody has to type them on the display.
fn configure() -> Result<(), Box<dyn Error>> {
    let mut settings = Settings::load()?;
    settings.home_assistant_url = ask("Home Assistant address (http://homeassistant.local:8123): ")?.trim_end_matches('/').to_owned();
    // Keep the token off the screen; this fails harmlessly when input is not a terminal.
    let _ = Command::new("stty").arg("-echo").status();
    let token = ask("Long-lived access token (hidden): ");
    let _ = Command::new("stty").arg("echo").status();
    println!();
    settings.home_assistant_token = token?;
    Client::new(&settings.home_assistant_url, &settings.home_assistant_token)?.test_connection()?;
    settings.save()?;
    println!("Connected and saved. Restart Rosebud to use it.");
    Ok(())
}

fn ask(question: &str) -> Result<String, Box<dyn Error>> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}
