//! An agent that stopped because it ran out of usage: Claude's "usage
//! limit reached" or "you've hit your limit", Codex's quota or rate limit.
//! Read from what the agent said, with the time it says the limit resets.
//! Values in, values out: the clock and the time zones are given.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use time::{Date, Duration, Month, OffsetDateTime, Time, Weekday};

use crate::model::Adapter;

/// What the agent said, as words that mean it ran out of usage.
const OUT_OF_USAGE: &[&str] = &[
    "usage limit",
    "usage_limit",
    "hit your limit",
    "session limit",
    "weekly limit",
    "hour limit",
    "opus limit",
    "sonnet limit",
    "fable limit",
    "rate limit",
    "rate_limit",
    "ratelimit",
    "quota",
    "too many requests",
    "status: 429",
    "status 429",
    "(429)",
    "credit balance is too low",
];

/// An agent out of usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    /// When its limit resets, in milliseconds since 1970, when what it said
    /// names a time.
    pub resets_at_ms: Option<i64>,
}

/// Why a run's agent failed, as far as what it said shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FailureKind {
    /// It ran out of usage: a usage limit, a quota or a rate limit.
    UsageLimit,
    /// Its CLI is not signed in.
    SignedOut,
    /// Anything else.
    Agent,
}

/// How a run's agent failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub kind: FailureKind,
    /// For `usage-limit`: when the agent said its limit resets, in
    /// milliseconds since 1970, when it named a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// When the core tries the run again by itself (`run.retry`), because
    /// its person turned on `usage.configure --retry-at-reset`; once only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<i64>,
}

/// How an agent failed, from what it said.
pub fn failure(adapter: Adapter, said: &str, now_ms: i64, offsets: Offsets<'_>) -> Failure {
    let (kind, resets_at_ms) = if crate::protocol::signed_out(adapter, said).is_some() {
        (FailureKind::SignedOut, None)
    } else if let Some(limit) = usage_limit(said, now_ms, offsets) {
        (FailureKind::UsageLimit, limit.resets_at_ms)
    } else {
        (FailureKind::Agent, None)
    };
    Failure {
        kind,
        resets_at_ms,
        retry_at_ms: None,
    }
}

/// How a run's agent failed and the reason the run gives, from what it
/// said; `retry_at_reset` when its person wants it tried again by itself
/// once its usage resets.
pub fn failed(
    adapter: Adapter,
    said: &str,
    now_ms: i64,
    offsets: Offsets<'_>,
    retry_at_reset: bool,
) -> (Failure, String) {
    let mut f = failure(adapter, said, now_ms, offsets);
    let reason = match f.kind {
        FailureKind::SignedOut => crate::protocol::signed_out(adapter, said),
        FailureKind::UsageLimit => {
            if retry_at_reset {
                f.retry_at_ms = f.resets_at_ms;
            }
            Some(format!(
                "the agent ran out of usage: try it again once it resets ({})",
                crate::text::inline(said.trim())
            ))
        }
        FailureKind::Agent => None,
    };
    (f, reason.unwrap_or_else(|| said.to_owned()))
}

/// The offset from UTC, in seconds, of a named time zone such as
/// `America/New_York`, or of this machine's own when `None`; `None` when
/// it is not known.
pub type Offsets<'a> = &'a dyn Fn(Option<&str>) -> Option<i32>;

/// What reads [`Offsets`] from the system: `platform::utc_offset`.
pub type UtcOffsets = fn(Option<&str>) -> Option<i32>;

/// Whether `said` says the agent ran out of usage, and when it resets.
pub fn usage_limit(said: &str, now_ms: i64, offsets: Offsets<'_>) -> Option<Limit> {
    let lower = said.to_lowercase();
    if !OUT_OF_USAGE.iter().any(|w| lower.contains(w)) {
        return None;
    }
    Some(Limit {
        resets_at_ms: resets_at(&lower, now_ms, offsets),
    })
}

/// When the limit resets, from the first time `said` names.
fn resets_at(said: &str, now_ms: i64, offsets: Offsets<'_>) -> Option<i64> {
    // Claude's own: `Claude AI usage limit reached|1734364800`.
    if let Some((_, after)) = said.split_once('|') {
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if (9..=11).contains(&digits.len()) {
            return digits.parse::<i64>().ok().map(|s| s * 1000);
        }
    }
    for anchor in [
        "resets",
        "reset at",
        "reset in",
        "try again at",
        "try again in",
        "available again at",
        "available again in",
    ] {
        if let Some(at) = said.find(anchor) {
            let rest = &said[at + anchor.len()..];
            let rest = if anchor.ends_with(" in") {
                ["in ", rest].concat()
            } else {
                rest.to_owned()
            };
            if let Some(ms) = when(&rest, now_ms, offsets) {
                return Some(ms);
            }
        }
    }
    None
}

/// The words of a time, without the punctuation between them.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '∙' | '·'))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The moment `text` names: `in 2 hours 13 minutes`, or a time of day
/// such as `4pm (america/new_york)`, `at 8:39 pm`, `mon 9am` or
/// `dec 18th, 2026 8:39 pm`.
fn when(text: &str, now_ms: i64, offsets: Offsets<'_>) -> Option<i64> {
    let words = words(text);
    let mut w: Vec<&str> = words.iter().map(String::as_str).collect();
    while w.first().is_some_and(|f| matches!(*f, "at" | "on" | "by")) {
        w.remove(0);
    }
    if w.first() == Some(&"in") {
        return after(&w[1..]).map(|d| now_ms + d);
    }
    clock(&w, text, now_ms, offsets)
}

/// A span such as `2 hours 13 minutes` or `4d 21h 47m`, in milliseconds.
fn after(words: &[&str]) -> Option<i64> {
    let mut total = 0i64;
    let mut number: Option<i64> = None;
    let mut seen = false;
    for word in words {
        if *word == "and" {
            continue;
        }
        let digits: String = word.chars().take_while(char::is_ascii_digit).collect();
        let unit = &word[digits.len()..];
        if !digits.is_empty() {
            number = Some(digits.parse().ok()?);
        }
        if unit.is_empty() {
            continue;
        }
        let Some(n) = number.take() else { break };
        let ms = match unit {
            "d" | "day" | "days" => 86_400_000,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600_000,
            "m" | "min" | "mins" | "minute" | "minutes" => 60_000,
            "s" | "sec" | "secs" | "second" | "seconds" => 1000,
            _ => break,
        };
        total = total.saturating_add(n.saturating_mul(ms));
        seen = true;
    }
    seen.then_some(total)
}

fn month(word: &str) -> Option<Month> {
    const MONTHS: [Month; 12] = [
        Month::January,
        Month::February,
        Month::March,
        Month::April,
        Month::May,
        Month::June,
        Month::July,
        Month::August,
        Month::September,
        Month::October,
        Month::November,
        Month::December,
    ];
    let word = word.get(..3)?;
    MONTHS
        .into_iter()
        .find(|m| m.to_string().to_lowercase().starts_with(word))
}

fn weekday(word: &str) -> Option<Weekday> {
    let word = word.get(..3)?;
    let mut day = Weekday::Monday;
    for _ in 0..7 {
        if day.to_string().to_lowercase().starts_with(word) {
            return Some(day);
        }
        day = day.next();
    }
    None
}

/// `4pm`, `4:12 pm`, `16:00`: the hour and minute.
fn time_of_day(words: &[&str]) -> Option<Time> {
    let first = words.first()?;
    let (clock, mut half) = match first.find(['a', 'p']) {
        Some(i) => (&first[..i], Some(&first[i..])),
        None => (*first, None),
    };
    if half.is_none() {
        half = words.get(1).copied().filter(|w| matches!(*w, "am" | "pm"));
    }
    let (h, m) = match clock.split_once(':') {
        Some((h, m)) => (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?),
        None if half.is_some() => (clock.parse::<u8>().ok()?, 0),
        None => return None,
    };
    let hour = match half {
        Some("am") if h == 12 => 0,
        Some("am") | None => h,
        Some("pm") if h == 12 => 12,
        Some("pm") => h.checked_add(12)?,
        Some(_) => return None,
    };
    Time::from_hms(hour, m, 0).ok()
}

/// The time zone named in parentheses after the time, such as
/// `(america/new_york)`, in its usual case.
fn zone(text: &str) -> Option<String> {
    let open = text.find('(')?;
    let close = open + text[open..].find(')')?;
    let name = text[open + 1..close].trim();
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
    if !ok {
        return None;
    }
    if name == "utc" {
        return Some("UTC".into());
    }
    // `america/new_york` is `America/New_York` on disk.
    let cased = name
        .split('/')
        .map(|part| {
            part.split('_')
                .map(|w| {
                    let mut c = w.chars();
                    c.next().map_or_else(String::new, |f| {
                        f.to_uppercase().collect::<String>() + c.as_str()
                    })
                })
                .collect::<Vec<_>>()
                .join("_")
        })
        .collect::<Vec<_>>()
        .join("/");
    Some(cased)
}

/// A time of day, perhaps on a weekday or a date, as the next such moment
/// in its zone.
fn clock(words: &[&str], text: &str, now_ms: i64, offsets: Offsets<'_>) -> Option<i64> {
    let mut i = 0;
    let on_day = words.first().and_then(|w| weekday(w));
    if on_day.is_some() {
        i += 1;
    }
    let mut date: Option<(Month, u8, Option<i32>)> = None;
    if let Some(m) = words.get(i).and_then(|w| month(w)) {
        let day: String = words
            .get(i + 1)?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let day = day.parse::<u8>().ok()?;
        i += 2;
        let year = words
            .get(i)
            .filter(|w| w.len() == 4)
            .and_then(|w| w.parse::<i32>().ok());
        if year.is_some() {
            i += 1;
        }
        date = Some((m, day, year));
    }
    let at = time_of_day(&words[i.min(words.len())..])?;
    let named = zone(text);
    let offset =
        offsets(named.as_deref()).or_else(|| named.as_ref().and_then(|_| offsets(None)))?;
    let offset = time::UtcOffset::from_whole_seconds(offset).ok()?;
    let now = OffsetDateTime::from_unix_timestamp(now_ms.div_euclid(1000))
        .ok()?
        .to_offset(offset);
    let today = now.date();
    let first: Date = match date {
        Some((m, d, Some(y))) => Date::from_calendar_date(y, m, d).ok()?,
        Some((m, d, None)) => {
            let this = Date::from_calendar_date(today.year(), m, d).ok()?;
            if this < today {
                Date::from_calendar_date(today.year() + 1, m, d).ok()?
            } else {
                this
            }
        }
        None => today,
    };
    let mut day = first;
    for _ in 0..8 {
        let moment = day.with_time(at).assume_offset(offset);
        let weekday_ok = on_day.is_none_or(|w| day.weekday() == w);
        if weekday_ok && (date.is_some() || moment > now) {
            let ms = moment.unix_timestamp() * 1000;
            return Some(ms);
        }
        day = day.checked_add(Duration::days(1))?;
    }
    None
}

/// When a limit resets, for a person: `4:00 PM` today, else `Mon 21 Dec,
/// 9:00 AM`, in the zone `offset` seconds from UTC (UTC, and said so, when
/// it is not known).
pub fn resets_words(at_ms: i64, now_ms: i64, offset: Option<i32>) -> Option<String> {
    let zone = time::UtcOffset::from_whole_seconds(offset.unwrap_or(0)).ok()?;
    let local = |ms: i64| {
        OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).map(|t| t.to_offset(zone))
    };
    let (at, now) = (local(at_ms).ok()?, local(now_ms).ok()?);
    let (hour, half) = match at.hour() {
        0 => (12, "AM"),
        h @ 1..=11 => (h, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    let utc = if offset.is_none() { " UTC" } else { "" };
    let time = format!("{hour}:{:02} {half}{utc}", at.minute());
    if at.date() == now.date() {
        return Some(time);
    }
    let day = at.weekday().to_string();
    let month = at.month().to_string();
    Some(format!(
        "{} {} {}, {time}",
        &day[..3],
        at.day(),
        &month[..3]
    ))
}
