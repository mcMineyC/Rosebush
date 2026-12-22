//! Runs the stand-in Home Assistant, to try Rosebush without a real one.
#[path = "support/mock.rs"]
mod mock;

fn main() {
    let mock = mock::Mock::start(18123);
    println!("Address {}, token {}", mock.url, mock::TOKEN);
    loop {
        std::thread::park();
    }
}
