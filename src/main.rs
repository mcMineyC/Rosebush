use rosebush::{home_assistant::Client, settings::Settings};
use std::error::Error;
use std::io::{BufRead, Write};
use std::process::Command;

fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        None => rosebush::run(),
        Some("configure") => configure(),
        Some(_) => Err("Usage: rosebush [configure]".into()),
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
    println!("Connected and saved. Restart Rosebush to use it.");
    println!("Notification port {}, token {}", settings.notification_port, settings.notification_api_token);
    Ok(())
}

fn ask(question: &str) -> Result<String, Box<dyn Error>> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}
