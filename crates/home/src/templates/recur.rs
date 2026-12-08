//! Recurring tasks (L2): a template's `schedule`, and which day's task is
//! due. A schedule is
//!
//! ```json
//! { "every": "week", "on": "friday", "start": "2026-12-07" }
//! ```
//!
//! `every` is `day`, `week` or `month`; `on` is a weekday for a week (default
//! Monday) or a day of the month, 1 to 31, for a month (default 1; a short
//! month uses its last day); `start` is the first day it may make a task.

use serde_json::Value;
pub use time::Date;
use time::{Duration, Month, OffsetDateTime, Weekday};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recurrence {
    Daily { start: Option<Date> },
    Weekly { on: Weekday, start: Option<Date> },
    Monthly { on: u8, start: Option<Date> },
}

impl Recurrence {
    pub fn from_value(v: &Value) -> Result<Recurrence, String> {
        let start = match v.get("start").filter(|s| !s.is_null()) {
            None => None,
            Some(s) => Some(
                s.as_str()
                    .and_then(day)
                    .ok_or("a schedule's start is a day, such as 2026-12-07")?,
            ),
        };
        let on = v.get("on").filter(|o| !o.is_null());
        match v.get("every").and_then(Value::as_str) {
            Some("day") if on.is_none() => Ok(Recurrence::Daily { start }),
            Some("day") => Err("a daily schedule has no `on`".into()),
            Some("week") => {
                let on = match on {
                    None => Weekday::Monday,
                    Some(o) => o
                        .as_str()
                        .and_then(weekday)
                        .ok_or("a weekly schedule's `on` is a weekday, such as friday")?,
                };
                Ok(Recurrence::Weekly { on, start })
            }
            Some("month") => {
                let on = match on {
                    None => 1,
                    Some(o) => o
                        .as_u64()
                        .and_then(|n| u8::try_from(n).ok())
                        .filter(|n| (1..=31).contains(n))
                        .ok_or("a monthly schedule's `on` is a day of the month, 1 to 31")?,
                };
                Ok(Recurrence::Monthly { on, start })
            }
            _ => Err("a schedule's `every` is day, week or month".into()),
        }
    }

    fn start(self) -> Option<Date> {
        match self {
            Recurrence::Daily { start }
            | Recurrence::Weekly { start, .. }
            | Recurrence::Monthly { start, .. } => start,
        }
    }

    /// The latest day on or before `today` the schedule falls on.
    fn latest(self, today: Date) -> Date {
        match self {
            Recurrence::Daily { .. } => today,
            Recurrence::Weekly { on, .. } => {
                let back = (7 + i64::from(today.weekday().number_days_from_monday())
                    - i64::from(on.number_days_from_monday()))
                    % 7;
                today - Duration::days(back)
            }
            Recurrence::Monthly { on, .. } => {
                let this = in_month(today.year(), today.month(), on);
                if this <= today {
                    return this;
                }
                let (year, month) = match today.month() {
                    Month::January => (today.year() - 1, Month::December),
                    m => (today.year(), m.previous()),
                };
                in_month(year, month, on)
            }
        }
    }
}

/// Day `on` of a month, or its last day when it is shorter.
fn in_month(year: i32, month: Month, on: u8) -> Date {
    let last = month.length(year);
    Date::from_calendar_date(year, month, on.min(last))
        .unwrap_or_else(|_| Date::from_calendar_date(year, month, 1).unwrap_or(Date::MIN))
}

/// The day whose task is due today, or `None`: the schedule's latest day
/// on or before `today`, when it is not before `start` and no task was
/// made for it or a later day (`last`). So a weekly schedule makes exactly
/// one task a week, however often the timer asks.
pub fn due(schedule: &Recurrence, last: Option<Date>, today: Date) -> Option<Date> {
    let at = schedule.latest(today);
    if schedule.start().is_some_and(|s| at < s) {
        return None;
    }
    if last.is_some_and(|l| l >= at) {
        return None;
    }
    Some(at)
}

fn weekday(name: &str) -> Option<Weekday> {
    let days = [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
        Weekday::Saturday,
        Weekday::Sunday,
    ];
    days.into_iter()
        .find(|d| d.to_string().eq_ignore_ascii_case(name.trim()))
}

/// A calendar day from `YYYY-MM-DD`, in the years 2000 to 2999: far enough
/// from the calendar's ends that the arithmetic never leaves it.
pub fn day(raw: &str) -> Option<Date> {
    let mut parts = raw.get(..10)?.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if raw.len() != 10 || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let month = Month::try_from(m.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?)
        .ok()
        .filter(|d| (2000..3000).contains(&d.year()))
}

/// The UTC calendar day at `now_ms`.
pub fn today(now_ms: i64) -> Date {
    OffsetDateTime::from_unix_timestamp(now_ms.div_euclid(1000))
        .map_or(OffsetDateTime::UNIX_EPOCH.date(), OffsetDateTime::date)
}

/// `YYYY-MM-DD`.
pub fn iso(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}
