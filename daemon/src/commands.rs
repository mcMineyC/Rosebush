//! Rosebush's own voice commands: what the sentences in `commands.ini` mean. They are matched together with those of the apps.
use crate::sentences::{Command, Commands, plain};
use chrono::{DateTime, Days, NaiveTime, TimeDelta, TimeZone, Timelike};
use rosebush_protocol::apps::Strip;
use rosebush_protocol::{CalendarView, PlaybackCommand, Repeat, Screen, VolumeChange};
use serde_json::{Map, Value, json};
use std::time::Duration;

const SENTENCES: &str = include_str!("commands.ini");
/// In percent, for "volume up" without a number.
const VOLUME_STEP: i16 = 10;
const DAY: u32 = 24 * 60;

#[derive(Clone, Debug, PartialEq)]
pub enum Order {
    Open(Screen),
    Playback(PlaybackCommand),
    Volume(VolumeChange),
    /// For the app with the alarms: the intent and its slots.
    Alarm(&'static str, Map<String, Value>),
    /// `name` is the length, or the time of the day at which it ends, whichever someone said.
    SetTimer { length: Duration, name: String },
    StopTimer,
    SnoozeTimer,
    ShutUp,
}

/// The sentences, with these apps by id and name.
pub fn sentences<'a>(apps: impl IntoIterator<Item = (&'a str, &'a str)>) -> Commands {
    let names: Vec<_> = apps.into_iter().filter_map(|(id, name)| app_slot(id, name)).collect();
    let build = |names| Commands::new(SENTENCES, &[("app".to_owned(), names)].into(), &Strip::Usual(true));
    build(names).or_else(|error| {
        log::error!("No app can be opened by voice: {error}");
        build(Vec::new())
    })
    .expect("Rosebush's own sentences are right")
}

/// How people say the name of an app. "LocalSend" can be written as one word or as two.
fn app_slot(id: &str, name: &str) -> Option<String> {
    let mut apart = String::new();
    let mut before = ' ';
    for letter in name.chars() {
        if letter.is_uppercase() && before.is_lowercase() {
            apart.push(' ');
        }
        apart.push(letter);
        before = letter;
    }
    // Only words are left, so nothing in a name can count as syntax.
    let mut ways: Vec<_> = [name, &apart].map(|name| {
        let mut words = plain(name);
        // Nobody says "app" twice.
        if words.len() > 1 && words.last().is_some_and(|word| word == "app") {
            words.pop();
        }
        words.join(" ")
    }).into();
    ways.dedup();
    (!ways[0].is_empty()).then(|| format!("({}){{app:{id}}}", ways.join(" | ")))
}

/// What to do, or `None` if it makes no sense, such as an alarm at 17 AM.
pub fn read<Zone: TimeZone>(command: &Command, now: &DateTime<Zone>, use_24_hour: bool) -> Option<Order> {
    let slots = Slots(&command.slots);
    let text = |name| slots.text(name);
    Some(match command.intent.as_str() {
        "Open" => Order::Open(match text("screen") {
            "for-you" => Screen::ForYou,
            "today" => Screen::Today,
            "media" => Screen::Media,
            "home-control" => Screen::HomeControl,
            "settings" => Screen::Settings,
            "apps" => Screen::Apps,
            "calendar" => Screen::Calendar(match text("view") {
                "month" => Some(CalendarView::Month),
                "week" => Some(CalendarView::Week),
                "day" => Some(CalendarView::Day),
                _ => None,
            }),
            _ => Screen::App(text("app").to_owned()),
        }),
        "Music" => Order::Playback(match text("command") {
            "play" => PlaybackCommand::Play,
            "pause" => PlaybackCommand::Pause,
            "next" => PlaybackCommand::Next,
            _ => PlaybackCommand::Previous,
        }),
        "Mode" => {
            let on = text("state") == "on";
            Order::Playback(match text("what") {
                "shuffle" => PlaybackCommand::Shuffle(on),
                _ if on => PlaybackCommand::Repeat(Repeat::All),
                _ => PlaybackCommand::Repeat(Repeat::Off),
            })
        }
        "Volume" => Order::Volume(match slots.number("level") {
            Some(level) => VolumeChange::To(level as u8),
            None => {
                let amount = slots.number("amount").map_or(VOLUME_STEP, |amount| amount as i16);
                VolumeChange::By(if text("direction") == "up" { amount } else { -amount })
            }
        }),
        "SetAlarm" => {
            let minute = match slots.length() {
                Some(length) => {
                    // Alarms know no seconds. A day later is the same time again.
                    if length > TimeDelta::hours(23) {
                        return None;
                    }
                    let next = minute_of(now) + 1;
                    let rounded = minute_of(&(now.clone() + length + TimeDelta::seconds(30)));
                    if rounded == minute_of(now) { next % DAY } else { rounded }
                }
                None => slots.minute_of_day(minute_of(now), use_24_hour)?,
            };
            Order::Alarm("SetAlarm", [("hour".to_owned(), json!(minute / 60)), ("minute".to_owned(), json!(minute % 60))].into_iter().collect())
        }
        "SetTimer" => match slots.length() {
            Some(length) => Order::SetTimer { length: length.to_std().ok()?, name: say_length(length) },
            None => {
                let minute = slots.minute_of_day(minute_of(now), use_24_hour)?;
                let time = NaiveTime::from_hms_opt(minute / 60, minute % 60, 0)?;
                let today = now.date_naive();
                let day = if time > now.time() { today } else { today + Days::new(1) };
                // `None` for an hour that the clocks leave out.
                let end = now.timezone().from_local_datetime(&day.and_time(time)).earliest()?;
                Order::SetTimer { length: (end - now.clone()).to_std().ok()?, name: time.format(if use_24_hour { "%H:%M" } else { "%-I:%M %p" }).to_string() }
            }
        },
        "Ringing" => match (text("action"), text("what")) {
            ("stop", "alarm") => Order::Alarm("StopAlarm", Map::new()),
            ("snooze", "alarm") => Order::Alarm("SnoozeAlarm", Map::new()),
            ("stop", _) => Order::StopTimer,
            _ => Order::SnoozeTimer,
        },
        "ShutUp" => Order::ShutUp,
        _ => return None,
    })
}

fn minute_of<Zone: TimeZone>(time: &DateTime<Zone>) -> u32 {
    time.hour() * 60 + time.minute()
}

/// Such as "1 hour and 30 minutes".
fn say_length(length: TimeDelta) -> String {
    let seconds = length.num_seconds();
    // "90 minutes" and "an hour and a half" may both be said this way.
    let parts = [(seconds / 3600, "hour"), (seconds / 60 % 60, "minute"), (seconds % 60, "second")];
    let mut parts: Vec<_> = parts.into_iter().filter(|(count, _)| *count > 0).map(|(count, unit)| format!("{count} {unit}{}", if count == 1 { "" } else { "s" })).collect();
    let last = parts.pop().unwrap_or_default();
    if parts.is_empty() { last } else { format!("{} and {last}", parts.join(", ")) }
}

struct Slots<'a>(&'a Map<String, Value>);

impl Slots<'_> {
    fn text(&self, name: &str) -> &str {
        self.0.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    /// The value of a tag such as `{hours:1}` is a text.
    fn number(&self, name: &str) -> Option<u32> {
        let value = self.0.get(name)?;
        value.as_u64().and_then(|number| number.try_into().ok()).or_else(|| value.as_str()?.parse().ok())
    }

    fn length(&self) -> Option<TimeDelta> {
        let count = |name| i64::from(self.number(name).unwrap_or_default());
        let half = match self.text("half") {
            "hour" => 30 * 60,
            "minute" => 30,
            _ => 0,
        };
        Some(TimeDelta::seconds(count("hours") * 3600 + count("minutes") * 60 + count("seconds") + half)).filter(|length| *length > TimeDelta::zero())
    }

    /// The minute of the day. "7:30" alone is whichever comes first, morning or evening, unless people here read 24 hours.
    fn minute_of_day(&self, now: u32, use_24_hour: bool) -> Option<u32> {
        let (hour, minute) = match self.number("clock") {
            Some(clock) => (clock / 100, clock % 100),
            None => (self.number("hour")?, self.number("minute").unwrap_or_default()),
        };
        if minute > 59 {
            return None;
        }
        let hours = match (self.text("period"), hour) {
            ("am", 1..=12) => vec![hour % 12],
            ("pm", 1..=12) => vec![hour % 12 + 12],
            ("pm", 13..) => vec![hour],
            ("am" | "pm", _) => return None,
            (_, 1..=12) if !use_24_hour => vec![hour % 12, hour % 12 + 12],
            _ => vec![hour],
        };
        let before = self.number("before").unwrap_or_default();
        let times = hours.into_iter().map(|hour| (hour * 60 + minute + DAY - before) % DAY);
        // This very minute has begun already, so it comes last.
        times.min_by_key(|time| (time + DAY - now - 1) % DAY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sentences::find;
    use chrono::{FixedOffset, NaiveDate};

    fn at(hour: u32, minute: u32, second: u32) -> DateTime<FixedOffset> {
        let time = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap().and_hms_opt(hour, minute, second).unwrap();
        FixedOffset::west_opt(8 * 3600).unwrap().from_local_datetime(&time).unwrap()
    }

    fn hear_at(now: DateTime<FixedOffset>, use_24_hour: bool, text: &str) -> Option<Order> {
        let own = sentences([("dev.rosebush.alarm", "Alarm"), ("dev.rosebush.localsend", "LocalSend"), ("x", "My (new) App"), ("y", "🙂")]);
        let (_, command) = find([(&String::new(), &own)], text, "Hey Jarvis")?;
        read(&command, &now, use_24_hour)
    }

    /// At three in the afternoon.
    fn hear(text: &str) -> Option<Order> {
        hear_at(at(15, 0, 10), false, text)
    }

    fn alarm(hour: u32, minute: u32) -> Option<Order> {
        Some(Order::Alarm("SetAlarm", [("hour".to_owned(), json!(hour)), ("minute".to_owned(), json!(minute))].into_iter().collect()))
    }

    fn timer(seconds: u64, name: &str) -> Option<Order> {
        Some(Order::SetTimer { length: Duration::from_secs(seconds), name: name.into() })
    }

    #[test]
    fn screens_open() {
        for (text, screen) in [
            ("Open for you.", Screen::ForYou),
            ("Open the Today page.", Screen::Today),
            ("open media", Screen::Media),
            ("Hey Jarvis, open the media player screen, please.", Screen::Media),
            ("open calendar", Screen::Calendar(None)),
            ("open the month calendar view", Screen::Calendar(Some(CalendarView::Month))),
            ("open the week calendar", Screen::Calendar(Some(CalendarView::Week))),
            ("open day calendar", Screen::Calendar(Some(CalendarView::Day))),
            ("open home control", Screen::HomeControl),
            ("open settings", Screen::Settings),
            ("open the apps page", Screen::Apps),
            ("Open the alarm app.", Screen::App("dev.rosebush.alarm".into())),
            ("open LocalSend app", Screen::App("dev.rosebush.localsend".into())),
            ("open the local send app screen", Screen::App("dev.rosebush.localsend".into())),
            ("open my new app", Screen::App("x".into())),
        ] {
            assert_eq!(hear(text), Some(Order::Open(screen)), "{text}");
        }
        for text in ["open", "open the alarm", "open the garage", "open the garage app", "open app"] {
            assert_eq!(hear(text), None, "{text}");
        }
    }

    #[test]
    fn music_and_volume_change() {
        use PlaybackCommand::{Next, Pause, Play, Previous, Repeat as Loop, Shuffle};
        for (text, command) in [
            ("Play.", Play),
            ("play the music", Play),
            ("Pause music, please.", Pause),
            ("next", Next),
            (" Hey Jarvis, next!", Next),
            ("Jarvis, next track, please.", Next),
            ("Next song.", Next),
            ("Previous track.", Previous),
            ("turn shuffle on", Shuffle(true)),
            ("Turn shuffle off.", Shuffle(false)),
            ("turn loop on", Loop(Repeat::All)),
            ("turn loop off", Loop(Repeat::Off)),
        ] {
            assert_eq!(hear(text), Some(Order::Playback(command)), "{text}");
        }
        for (text, change) in [
            ("Volume up.", VolumeChange::By(10)),
            ("turn the volume down", VolumeChange::By(-10)),
            ("Turn volume up by 25%.", VolumeChange::By(25)),
            ("volume down by five", VolumeChange::By(-5)),
            ("turn the volume up to 80 percent", VolumeChange::To(80)),
            ("volume down to zero", VolumeChange::To(0)),
        ] {
            assert_eq!(hear(text), Some(Order::Volume(change)), "{text}");
        }
        for text in ["", "Hey Jarvis.", "song", "What is next?", "Next alarm", "What was the previous song?", "play some jazz", "turn the light on", "volume up to 200", "volume"] {
            assert_eq!(hear(text), None, "{text}");
        }
    }

    #[test]
    fn alarms_have_a_time() {
        for (text, hour, minute) in [
            ("Set an alarm for 7:30 a.m.", 7, 30),
            ("set an alarm for 7 AM", 7, 0),
            ("set an alarm for 7:05 PM", 19, 5),
            ("Set an alarm for seven thirty.", 19, 30),
            ("set an alarm for seven oh five in the morning", 7, 5),
            ("set an alarm for 7", 19, 0),
            // Three has just passed.
            ("set an alarm for 3", 3, 0),
            ("set an alarm for 2:59", 2, 59),
            ("set an alarm for 3:01", 15, 1),
            ("set an alarm for 8 o'clock", 20, 0),
            ("set an alarm for 730 am", 7, 30),
            ("set an alarm for 19:45", 19, 45),
            ("set an alarm for 00:15", 0, 15),
            ("set an alarm for noon", 12, 0),
            ("set an alarm for midnight", 0, 0),
            ("set an alarm for 12 am", 0, 0),
            ("set an alarm for 12 pm", 12, 0),
            ("set an alarm for half past six in the evening", 18, 30),
            ("set an alarm for quarter to seven am", 6, 45),
            ("set an alarm for quarter to one am", 0, 45),
            ("set an alarm for 10 minutes", 15, 10),
            ("set an alarm for 10 minutes from now", 15, 10),
            ("set an alarm in an hour and a half", 16, 30),
            ("set an alarm for 10 seconds", 15, 1),
            ("set an alarm for 9 hours", 0, 0),
        ] {
            assert_eq!(hear(text), alarm(hour, minute), "{text}");
        }
        for text in ["set an alarm", "set an alarm for 17 am", "set an alarm for 0 pm", "set an alarm for 775", "set an alarm for 25:00", "set an alarm for Monday", "set an alarm for 24 hours"] {
            assert_eq!(hear(text), None, "{text}");
        }
        assert_eq!(hear_at(at(15, 0, 0), true, "set an alarm for 7"), alarm(7, 0));
        assert_eq!(hear_at(at(23, 59, 50), false, "set an alarm for 5 seconds"), alarm(0, 0));
    }

    #[test]
    fn timers_have_a_length_or_an_end() {
        for (text, seconds, name) in [
            ("Set a timer for 10 minutes.", 600, "10 minutes"),
            ("set a countdown for one minute", 60, "1 minute"),
            ("set a timer for a minute and 5 seconds", 65, "1 minute and 5 seconds"),
            ("set a timer for ninety minutes", 5400, "1 hour and 30 minutes"),
            ("set a timer for an hour and a half", 5400, "1 hour and 30 minutes"),
            ("set a timer for 1.5 hours", 5400, "1 hour and 30 minutes"),
            ("set a timer for two and a half minutes", 150, "2 minutes and 30 seconds"),
            ("set a timer for half an hour", 1800, "30 minutes"),
            ("set a timer for an hour", 3600, "1 hour"),
            ("set a timer for 1 hour, 2 minutes and 3 seconds", 3723, "1 hour, 2 minutes and 3 seconds"),
            ("set a timer for 3:30", 1790, "3:30 PM"),
            ("set a timer until 4 PM", 3590, "4:00 PM"),
            ("set a timer for 2 pm", 23 * 3600 - 10, "2:00 PM"),
        ] {
            assert_eq!(hear(text), timer(seconds, name), "{text}");
        }
        // It could be a length whose unit got lost. A name is for Home Assistant.
        for text in ["set a timer for 10", "set a timer for 0 minutes", "set a timer", "set a pizza timer for 10 minutes"] {
            assert_eq!(hear(text), None, "{text}");
        }
        assert_eq!(hear_at(at(15, 0, 0), true, "set a timer for 15:30"), timer(1800, "15:30"));
    }

    #[test]
    fn what_rings_stops() {
        for (text, order) in [
            ("Stop the alarm!", Order::Alarm("StopAlarm", Map::new())),
            ("snooze my alarm", Order::Alarm("SnoozeAlarm", Map::new())),
            ("stop timer", Order::StopTimer),
            ("Snooze the timer.", Order::SnoozeTimer),
            ("Shut up!", Order::ShutUp),
        ] {
            assert_eq!(hear(text), Some(order), "{text}");
        }
        assert_eq!(hear("stop"), None);
    }
}
