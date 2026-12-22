//! The current time in Home Assistant's time zone. A Pi has no battery-backed
//! clock and often keeps the wrong zone, so Home Assistant's time wins once known.
use chrono::{DateTime, FixedOffset, Local, TimeDelta, Utc};
use std::sync::Mutex;

static REFERENCE: Mutex<Option<(TimeDelta, FixedOffset)>> = Mutex::new(None);

pub fn set_reference(server_time: DateTime<FixedOffset>) {
    let skew = server_time.with_timezone(&Utc) - Utc::now();
    *REFERENCE.lock().unwrap() = Some((skew, *server_time.offset()));
}

pub fn now() -> DateTime<FixedOffset> {
    at(Utc::now())
}

/// A moment on this device's own clock.
pub fn at(moment: DateTime<Utc>) -> DateTime<FixedOffset> {
    match *REFERENCE.lock().unwrap() {
        Some((skew, offset)) => (moment + skew).with_timezone(&offset),
        None => moment.with_timezone(&Local).fixed_offset(),
    }
}
