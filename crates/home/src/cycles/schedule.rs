//! The cycle schedule: from a project's `cycles:` config, the cycles that
//! exist and today, which cycles to create and which to close.

use serde_json::Value;
use time::{Date, Duration, Month, OffsetDateTime, Weekday};

/// How a project's cycles run, from the `cycles:` block of its config:
///
/// ```yaml
/// cycles:
///   length: 2        # weeks, 1 to 8
///   startDay: monday
///   cooldown: 0      # weeks between cycles, 0 to 4
///   upcoming: 2      # cycles made ahead, 1 to 15
///   start: 2026-12-07  # optional: the first cycle's first day
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub length_weeks: u8,
    pub cooldown_weeks: u8,
    pub start_day: Weekday,
    pub upcoming: u8,
    pub start: Option<Date>,
}

impl Schedule {
    /// The schedule `config` declares, or `None` when it has no `cycles:`
    /// block or the block says `enabled: false`.
    pub fn from_config(config: &Value) -> Result<Option<Schedule>, String> {
        let Some(c) = config.get("cycles").filter(|c| !c.is_null()) else {
            return Ok(None);
        };
        if !c.is_object() {
            return Err("`cycles` is a block of settings".into());
        }
        if c["enabled"] == false {
            return Ok(None);
        }
        let number = |key: &str, default: u8, lo: u8, hi: u8| -> Result<u8, String> {
            match c.get(key).filter(|v| !v.is_null()) {
                None => Ok(default),
                Some(v) => v
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .filter(|n| (lo..=hi).contains(n))
                    .ok_or_else(|| format!("`cycles.{key}` is a whole number from {lo} to {hi}")),
            }
        };
        let start_day = match c.get("startDay").and_then(Value::as_str) {
            None => Weekday::Monday,
            Some(name) => weekday(name)
                .ok_or_else(|| format!("`cycles.startDay` `{name}` is not a day of the week"))?,
        };
        let start = match c.get("start").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .and_then(day)
                    .ok_or("`cycles.start` is a day, such as 2026-12-07")?,
            ),
        };
        Ok(Some(Schedule {
            length_weeks: number("length", 2, 1, 8)?,
            cooldown_weeks: number("cooldown", 0, 0, 4)?,
            start_day,
            upcoming: number("upcoming", 2, 1, 15)?,
            start,
        }))
    }

    fn length(&self) -> Duration {
        Duration::weeks(i64::from(self.length_weeks))
    }

    /// From one cycle's start to the next's.
    fn period(&self) -> Duration {
        Duration::weeks(i64::from(self.length_weeks) + i64::from(self.cooldown_weeks))
    }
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

/// A cycle's number and days, both `start` and `end` inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub number: u64,
    pub start: Date,
    pub end: Date,
    pub closed: bool,
}

impl Span {
    /// The span a stored cycle value holds.
    pub fn of(value: &Value) -> Option<Span> {
        Some(Span {
            number: value["number"].as_u64()?,
            start: day(value["start"].as_str()?)?,
            end: day(value["end"].as_str()?)?,
            closed: value["closed"] == true,
        })
    }

    pub fn holds(&self, today: Date) -> bool {
        self.start <= today && today <= self.end
    }
}

/// What the timer does today.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// Cycles to make, in order.
    pub create: Vec<Span>,
    /// Cycles that ended and are still open, by number.
    pub close: Vec<u64>,
    /// The cycle unfinished tasks of a closed cycle move into: the one that
    /// holds today, else the first upcoming one.
    pub into: Option<u64>,
}

/// The cycles to create and close today, given those that exist. The
/// current cycle and `upcoming` cycles after it always exist afterwards;
/// cycles that would already have ended (the core was off) are skipped,
/// their numbers kept for the next.
pub fn plan(schedule: &Schedule, existing: &[Span], today: Date) -> Plan {
    let mut all: Vec<Span> = existing.to_vec();
    all.sort_by_key(|s| s.number);
    let mut out = Plan {
        close: all
            .iter()
            .filter(|s| !s.closed && s.end < today)
            .map(|s| s.number)
            .collect(),
        ..Plan::default()
    };
    let (mut number, mut start) = match all.last() {
        Some(last) => (
            last.number + 1,
            last.end + Duration::DAY + cooldown(schedule),
        ),
        None => (
            1,
            schedule
                .start
                .unwrap_or_else(|| on_or_before(today, schedule.start_day)),
        ),
    };
    // Skip whole periods that are already over.
    let span_end = |start: Date| start + schedule.length() - Duration::DAY;
    if span_end(start) < today {
        let behind = (today - span_end(start)).whole_days();
        let period = schedule.period().whole_days();
        let skip = (behind + period - 1) / period;
        start += Duration::days(skip * period);
    }
    let ahead = |all: &[Span]| all.iter().filter(|s| s.start > today).count();
    while ahead(&all) < usize::from(schedule.upcoming) {
        let span = Span {
            number,
            start,
            end: span_end(start),
            closed: false,
        };
        all.push(span);
        out.create.push(span);
        number += 1;
        start += schedule.period();
    }
    out.into = all
        .iter()
        .find(|s| s.holds(today))
        .or_else(|| {
            all.iter()
                .filter(|s| s.start > today)
                .min_by_key(|s| s.start)
        })
        .map(|s| s.number);
    out
}

fn cooldown(schedule: &Schedule) -> Duration {
    Duration::weeks(i64::from(schedule.cooldown_weeks))
}

/// The last `weekday` on or before `date`.
fn on_or_before(date: Date, weekday: Weekday) -> Date {
    let back = (7 + i64::from(date.weekday().number_days_from_monday())
        - i64::from(weekday.number_days_from_monday()))
        % 7;
    date - Duration::days(back)
}

/// A calendar day from `YYYY-MM-DD`, in the years 2000 to 2999: far enough
/// from the calendar's ends that a cycle's arithmetic never leaves it.
pub fn day(raw: &str) -> Option<Date> {
    parse(raw).filter(|d| (2000..3000).contains(&d.year()))
}

fn parse(raw: &str) -> Option<Date> {
    let mut parts = raw.get(..10)?.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if raw.len() != 10 || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let month = Month::try_from(m.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()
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
