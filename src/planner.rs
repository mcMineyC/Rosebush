//! The full-screen calendar: which days it shows and where their events go.
//! Nothing here touches the window or the network.
use crate::home_assistant::CalendarEvent;
use crate::model::{Connection, DayEvent, Model, format_time, relative_day};
use chrono::{DateTime, Datelike, Days, FixedOffset, Months, NaiveDate, NaiveTime, TimeDelta, Timelike};
use std::collections::HashMap;

const DAY: i32 = 24 * 60;
/// Shorter events are drawn this long, or their titles would not fit.
const SHORTEST: i32 = 30;
/// All-day events above the hours; more than this become a number.
const ALL_DAY_ROWS: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Period {
    #[default]
    Month,
    Week,
    Day,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Progress {
    #[default]
    Loading,
    Complete,
    Failed,
}

#[derive(Default)]
struct Month {
    events: HashMap<String, Vec<CalendarEvent>>,
    progress: Progress,
}

/// What someone is looking at.
#[derive(Default)]
pub struct Planner {
    open: bool,
    /// Kept while the calendar is closed.
    period: Period,
    /// `None` stays with today, also after midnight.
    day: Option<NaiveDate>,
    /// Fetched events by the first day of their month.
    months: HashMap<NaiveDate, Month>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub period: Period,
    pub title: String,
    /// Why events may be missing.
    pub note: String,
    pub shows_today: bool,
    pub days: Vec<PageDay>,
    pub blocks: Vec<Block>,
    pub all_day_rows: i32,
    /// Labels of the hours.
    pub hours: Vec<String>,
    /// The column of today, or -1, and the minute of the day.
    pub now_column: i32,
    pub now: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageDay {
    /// Relative to today, such as "Tomorrow".
    pub title: String,
    pub weekday: String,
    pub number: String,
    pub month: String,
    pub today: bool,
    /// Belongs to the month before or after.
    pub outside: bool,
    pub count: i32,
    /// In a month these are all kinds of events, otherwise only all-day ones.
    pub events: Vec<DayEvent>,
    /// How many did not fit into `events`.
    pub more: i32,
}

/// An event among the hours. Times are minutes of the day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub event: DayEvent,
    pub column: i32,
    pub start: i32,
    pub length: i32,
    /// Events at the same time stand side by side.
    pub lane: i32,
    pub lanes: i32,
}

fn week_start(day: NaiveDate, monday_first: bool) -> NaiveDate {
    let weekday = day.weekday();
    day - Days::new(if monday_first { weekday.num_days_from_monday() } else { weekday.num_days_from_sunday() }.into())
}

fn month_start(day: NaiveDate) -> NaiveDate {
    day - Days::new(day.day0().into())
}

/// The first day and the number of days of the whole weeks that cover a month.
fn month_grid(month: NaiveDate, monday_first: bool) -> (NaiveDate, u64) {
    let first = week_start(month, monday_first);
    let end = week_start(month + Months::new(1) - Days::new(1), monday_first) + Days::new(7);
    (first, (end - first).num_days() as u64)
}

/// The days to ask Home Assistant for. A week more on either side covers whole weeks, whichever
/// day they start on, and days that start at another hour once the clocks have changed.
pub fn month_range(month: NaiveDate) -> (NaiveDate, u64) {
    let (first, end) = (month - Days::new(7), month + Months::new(1) + Days::new(7));
    (first, (end - first).num_days() as u64)
}

impl Planner {
    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.day = None;
        self.months.clear();
    }

    pub fn set_period(&mut self, period: Period) {
        self.period = period;
    }

    pub fn go_to_today(&mut self) {
        self.day = None;
    }

    /// Goes some months, weeks or days on, or back.
    pub fn step(&mut self, by: i32, today: NaiveDate) {
        let (day, count) = (self.day(today), by.unsigned_abs());
        let days = Days::new(u64::from(count) * if self.period == Period::Week { 7 } else { 1 });
        let next = match (self.period, by > 0) {
            (Period::Month, true) => day.checked_add_months(Months::new(count)),
            (Period::Month, false) => day.checked_sub_months(Months::new(count)),
            (_, true) => day.checked_add_days(days),
            (_, false) => day.checked_sub_days(days),
        };
        let Some(next) = next else { return };
        let is_today = next == today || self.period == Period::Month && month_start(next) == month_start(today);
        self.day = Some(next).filter(|_| !is_today);
    }

    /// Shows one of the visible days by itself.
    pub fn choose(&mut self, index: usize, today: NaiveDate, monday_first: bool) {
        if let Some(day) = self.days(today, monday_first).get(index).copied() {
            self.day = Some(day).filter(|day| *day != today);
            self.period = Period::Day;
        }
    }

    fn day(&self, today: NaiveDate) -> NaiveDate {
        self.day.unwrap_or(today)
    }

    fn days(&self, today: NaiveDate, monday_first: bool) -> Vec<NaiveDate> {
        let day = self.day(today);
        let (first, count) = match self.period {
            Period::Month => month_grid(month_start(day), monday_first),
            Period::Week => (week_start(day, monday_first), 7),
            Period::Day => (day, 1),
        };
        first.iter_days().take(count as usize).collect()
    }

    /// The month to fetch. Its whole weeks also cover the shown week or day.
    /// `None` if nobody is looking or, unless `again` is set, it is there or on its way.
    pub fn month_to_fetch(&mut self, today: NaiveDate, again: bool) -> Option<NaiveDate> {
        if !self.open {
            return None;
        }
        let month = month_start(self.day(today));
        if again {
            // The others are as old as this one.
            self.months.retain(|other, _| *other == month);
        } else if self.months.get(&month).is_some_and(|month| month.progress != Progress::Failed) {
            return None;
        }
        self.months.entry(month).or_default().progress = Progress::Loading;
        Some(month)
    }

    /// Calendars that failed are missing from `events` and keep what they had.
    pub fn fetched(&mut self, month: NaiveDate, events: HashMap<String, Vec<CalendarEvent>>, complete: bool) {
        if self.open {
            let month = self.months.entry(month).or_default();
            month.events.extend(events);
            month.progress = if complete { Progress::Complete } else { Progress::Failed };
        }
    }
}

impl Model {
    pub fn calendar_page(&self, use_24_hour: bool, monday_first: bool, now: DateTime<FixedOffset>) -> Page {
        let planner = &self.planner;
        if !planner.open {
            return Page::default();
        }
        let (today, period) = (now.date_naive(), planner.period);
        let (chosen, days) = (planner.day(today), planner.days(today, monday_first));
        let none = Month::default();
        let month = planner.months.get(&month_start(chosen)).unwrap_or(&none);
        let (calendars, without_duplicates) = self.calendar_order();
        // Lower rows leave less room for events.
        let room = match days.len() / 7 {
            6 => 2,
            4 | 5 => 3,
            _ => ALL_DAY_ROWS,
        };

        let mut page = Page {
            period,
            title: title(period, chosen, &days, today),
            note: match (&self.connection, month.progress) {
                (Connection::Connected, _) if calendars.is_empty() => "Home Assistant has no calendars",
                (Connection::Connected, Progress::Loading) if month.events.is_empty() => "Loading…",
                (Connection::Connected, Progress::Failed) => "Some events could not be loaded",
                (Connection::Connected, _) => "",
                (Connection::Connecting, _) => "Connecting…",
                _ => "Home Assistant is not connected",
            }
            .into(),
            shows_today: days.contains(&today) && (period != Period::Month || month_start(chosen) == month_start(today)),
            hours: (0..24).map(|hour| hour_label(hour, use_24_hour)).collect(),
            now_column: days.iter().position(|day| *day == today).map_or(-1, |column| column as i32),
            now: (now.hour() * 60 + now.minute()) as i32,
            ..Default::default()
        };
        for (column, day) in days.into_iter().enumerate() {
            let mut events = self.events_on(day, &month.events, &calendars, without_duplicates, use_24_hour, now);
            let count = events.len();
            if period != Period::Month {
                let mut blocks = Vec::new();
                events.retain(|(event, shown)| {
                    let Some((start, end)) = hours_on(event, day) else { return true };
                    blocks.push(Block { event: shown.clone(), column: column as i32, start, length: end - start, ..Default::default() });
                    false
                });
                side_by_side(&mut blocks);
                page.blocks.extend(blocks);
            }
            // The number of those left out needs a row of its own.
            let shown = if events.len() > room { room - 1 } else { events.len() };
            page.all_day_rows = page.all_day_rows.max(events.len().min(room) as i32);
            page.days.push(PageDay {
                title: relative_day(day, today),
                weekday: day.format("%a").to_string(),
                number: day.day().to_string(),
                month: day.format("%B").to_string(),
                today: day == today,
                outside: period == Period::Month && day.month() != chosen.month(),
                count: count as i32,
                more: (events.len() - shown) as i32,
                events: events.into_iter().take(shown).map(|(_, event)| event).collect(),
            });
        }
        page
    }

    /// The calendars in the order of the dashboard's calendar card, so that they keep its
    /// colours, and whether it hides duplicates.
    fn calendar_order(&self) -> (Vec<String>, bool) {
        let cards = || self.cards.iter().filter(|card| card.card_type.contains("calendar"));
        let known = self.calendars();
        let mut order: Vec<String> = Vec::new();
        for calendar in cards().flat_map(|card| &card.entities).filter(|entity| known.contains(entity)).chain(&known) {
            if !order.contains(calendar) {
                order.push(calendar.clone());
            }
        }
        (order, cards().any(|card| card.config["filter_duplicates"] == true))
    }
}

fn title(period: Period, chosen: NaiveDate, days: &[NaiveDate], today: NaiveDate) -> String {
    let with_year = |text: String, day: NaiveDate| if day.year() == today.year() { text } else { format!("{text}, {}", day.year()) };
    match (period, days) {
        (Period::Month, _) => chosen.format("%B %Y").to_string(),
        (Period::Week, [first, .., last]) if first.month() == last.month() => with_year(format!("{} – {}", first.format("%B %-d"), last.day()), *last),
        (Period::Week, [first, .., last]) => with_year(format!("{} – {}", first.format("%b %-d"), last.format("%b %-d")), *last),
        _ => with_year(chosen.format("%A, %B %-d").to_string(), chosen),
    }
}

fn hour_label(hour: u32, use_24_hour: bool) -> String {
    let time = NaiveTime::from_hms_opt(hour, 0, 0).unwrap_or_default();
    if use_24_hour { format_time(time, true) } else { time.format("%-I %p").to_string() }
}

/// The part of an event on this day, or `None` if it belongs above the hours.
fn hours_on(event: &CalendarEvent, day: NaiveDate) -> Option<(i32, i32)> {
    let start = event.start?;
    let end = event.end.unwrap_or(start);
    if end - start >= TimeDelta::days(1) {
        return None;
    }
    let minute = |time: DateTime<FixedOffset>| (time.hour() * 60 + time.minute()) as i32;
    let from = if event.day < day { 0 } else { minute(start).min(DAY - SHORTEST) };
    let to = if end.date_naive() > day { DAY } else { minute(end) };
    Some((from, to.max(from + SHORTEST)))
}

/// Gives events of one day that overlap a lane each.
fn side_by_side(blocks: &mut [Block]) {
    blocks.sort_by_key(|block| (block.start, -block.length));
    let mut first = 0;
    // When each lane is free again.
    let mut lanes: Vec<i32> = Vec::new();
    for index in 0..blocks.len() {
        let (start, end) = (blocks[index].start, blocks[index].start + blocks[index].length);
        if lanes.iter().all(|free| *free <= start) {
            blocks[first..index].iter_mut().for_each(|block| block.lanes = lanes.len() as i32);
            lanes.clear();
            first = index;
        }
        let lane = lanes.iter().position(|free| *free <= start).unwrap_or_else(|| {
            lanes.push(0);
            lanes.len() - 1
        });
        lanes[lane] = end;
        blocks[index].lane = lane as i32;
    }
    blocks[first..].iter_mut().for_each(|block| block.lanes = lanes.len() as i32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_assistant::parse_dashboard;
    use serde_json::json;

    fn now() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-22T09:05:30-08:00").unwrap()
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn timed(start: &str, end: &str, summary: &str) -> CalendarEvent {
        let [start, end] = [start, end].map(|time| DateTime::parse_from_rfc3339(&format!("{time}:00-08:00")).unwrap());
        CalendarEvent { day: start.date_naive(), last_day: (end - TimeDelta::seconds(1)).date_naive(), start: Some(start), end: Some(end), summary: summary.into() }
    }

    fn all_day(day: &str, last_day: &str, summary: &str) -> CalendarEvent {
        CalendarEvent { day: date(day), last_day: date(last_day), start: None, end: None, summary: summary.into() }
    }

    /// A home with an open calendar and these events in December 2026.
    fn home(period: Period, events: Vec<CalendarEvent>) -> Model {
        let mut model = Model { connection: Connection::Connected, ..Default::default() };
        model.states.insert("calendar.a".into(), json!({"state": "off", "attributes": {"friendly_name": "Home"}}));
        model.planner.open();
        model.planner.set_period(period);
        let month = model.planner.month_to_fetch(now().date_naive(), false).unwrap();
        model.planner.fetched(month, HashMap::from([("calendar.a".into(), events)]), true);
        model
    }

    #[test]
    fn a_month_has_whole_weeks() {
        let grid = |month| {
            let (first, count) = month_grid(date(month), false);
            (first.to_string(), count)
        };
        assert_eq!(grid("2026-12-01"), ("2026-11-29".into(), 35));
        assert_eq!(grid("2026-02-01"), ("2026-02-01".into(), 28));
        assert_eq!(grid("2026-08-01"), ("2026-07-26".into(), 42));
    }

    #[test]
    fn a_month_shows_what_fits_and_counts_the_rest() {
        let events = (1..=5).map(|hour| timed(&format!("2026-12-24T0{hour}:00"), &format!("2026-12-24T0{hour}:30"), "Call")).collect();
        let page = home(Period::Month, events).calendar_page(false, false, now());
        assert_eq!((page.title.as_str(), page.note.as_str(), page.shows_today, page.days.len()), ("December 2026", "", true, 35));
        assert!(page.days[0].outside && !page.days[2].outside && page.days[23].today && page.blocks.is_empty());
        let day = &page.days[25];
        assert_eq!((day.number.as_str(), day.count, day.events.len(), day.more), ("24", 5, 2, 3));
    }

    #[test]
    fn a_week_puts_events_at_their_hours() {
        let page = home(Period::Week, vec![
            timed("2026-12-22T10:00", "2026-12-22T12:00", "Long"),
            timed("2026-12-22T10:30", "2026-12-22T10:40", "Short"),
            timed("2026-12-22T11:00", "2026-12-22T11:30", "After short"),
            timed("2026-12-22T12:00", "2026-12-22T13:00", "Alone"),
            timed("2026-12-24T22:00", "2026-12-25T01:00", "Late"),
            timed("2026-12-20T09:00", "2026-12-21T17:00", "Trip"),
            all_day("2026-12-25", "2026-12-25", "Christmas"),
        ])
        .calendar_page(false, false, now());
        assert_eq!((page.title.as_str(), page.now_column, page.now, page.all_day_rows), ("December 20 – 26", 2, 545, 1));
        let blocks: Vec<_> = page.blocks.iter().map(|block| (block.event.title.as_str(), block.column, block.start, block.length, block.lane, block.lanes)).collect();
        assert_eq!(blocks, [
            ("Long", 2, 600, 120, 0, 2),
            ("Short", 2, 630, 30, 1, 2),
            ("After short", 2, 660, 30, 1, 2),
            ("Alone", 2, 720, 60, 0, 1),
            ("Late", 4, 1320, 120, 0, 1),
            ("Late", 5, 0, 60, 0, 1),
        ]);
        let all_day: Vec<_> = page.days.iter().map(|day| day.events.iter().map(|event| event.title.as_str()).collect::<Vec<_>>()).collect();
        assert_eq!(all_day, [vec!["Trip"], vec!["Trip"], vec![], vec![], vec![], vec!["Christmas"], vec![]]);
        assert_eq!((page.hours[0].as_str(), page.hours[13].as_str()), ("12 AM", "1 PM"));
    }

    #[test]
    fn stepping_and_choosing_move_through_time() {
        let today = now().date_naive();
        let mut model = home(Period::Month, Vec::new());
        let title = |model: &Model| model.calendar_page(false, false, now()).title;
        model.planner.step(1, today);
        assert_eq!((title(&model).as_str(), model.calendar_page(false, false, now()).note.as_str()), ("January 2027", "Loading…"));
        assert!(!model.calendar_page(false, false, now()).shows_today);
        assert_eq!(model.planner.month_to_fetch(today, false), Some(date("2027-01-01")));
        assert_eq!(model.planner.month_to_fetch(today, false), None, "it is on its way");
        model.planner.fetched(date("2027-01-01"), HashMap::new(), false);
        assert_eq!(model.calendar_page(false, false, now()).note, "Some events could not be loaded");
        model.planner.step(-1, today);
        assert_eq!(model.planner.day, None, "back to today");
        // The grid starts on November 29.
        model.planner.choose(24, today, false);
        assert_eq!(title(&model), "Wednesday, December 23");
        model.planner.step(-1, today);
        assert_eq!((title(&model).as_str(), model.planner.day), ("Tuesday, December 22", None));
        model.planner.set_period(Period::Week);
        model.planner.step(1, today);
        assert_eq!(title(&model), "Dec 27 – Jan 2, 2027");
        model.planner.close();
        assert_eq!(model.calendar_page(false, false, now()), Page::default());
        assert_eq!(model.planner.month_to_fetch(today, true), None, "nobody is looking");
        model.planner.open();
        assert_eq!(title(&model), "December 20 – 26");
    }

    #[test]
    fn weeks_can_start_on_monday() {
        let today = now().date_naive();
        let mut model = home(Period::Month, Vec::new());
        let page = model.calendar_page(false, true, now());
        assert_eq!((page.days.len(), page.days[0].weekday.as_str(), page.days[0].number.as_str(), page.now_column), (35, "Mon", "30", 22));
        model.planner.set_period(Period::Week);
        assert_eq!(model.calendar_page(false, true, now()).title, "December 21 – 27");
        model.planner.choose(6, today, true);
        assert_eq!(model.calendar_page(false, true, now()).title, "Sunday, December 27");
        // A Sunday belongs to the week before it.
        assert_eq!(week_start(date("2026-12-27"), true), date("2026-12-21"));
        // What is fetched covers both kinds of weeks.
        for month in (1..=12).filter_map(|month| NaiveDate::from_ymd_opt(2026, month, 1)) {
            let (from, count) = month_range(month);
            for monday_first in [false, true] {
                let (first, shown) = month_grid(month, monday_first);
                assert!(from < first && first + Days::new(shown) < from + Days::new(count));
            }
        }
    }

    #[test]
    fn calendars_keep_the_colours_of_the_card() {
        let mut model = home(Period::Day, Vec::new());
        model.states.insert("calendar.b".into(), json!({"state": "off"}));
        model.cards = parse_dashboard(&json!({"views": [{"cards": [{"type": "custom:calendar-card-pro", "filter_duplicates": true, "entities": ["calendar.b", "calendar.a"]}]}]}));
        assert_eq!(model.calendar_order(), (vec!["calendar.b".to_owned(), "calendar.a".to_owned()], true));
    }
}
