//! When the morning brief comes, decided from values: once a day at its
//! time on its person's clock (`methods::clock`).
//!
//! - A Mac asleep then gets it when it wakes, up to [`LATE_MS`] late.
//!   Later than that the day has moved on: it is left out, and the next
//!   brief looks back over that day too.
//! - After a start or a wake it waits [`SETTLE_MS`], so it says how pull
//!   requests stand now and not how they stood when the lid closed.
//! - A new time never brings a second brief the same day.

use serde::{Deserialize, Serialize};
use time::{Date, Duration, OffsetDateTime, Time, UtcOffset};

use super::brief::{Brief, Span};

const MINUTE_MS: i64 = 60_000;
/// How late a brief may still come.
pub const LATE_MS: i64 = 6 * 60 * MINUTE_MS;
/// How long a core that just started or woke looks around first.
pub const SETTLE_MS: i64 = 90_000;
/// A gap between two looks longer than this was a sleep.
const ASLEEP_MS: i64 = MINUTE_MS;
/// When the night a brief covers begins: work merged before then was
/// merged with its person around.
const EVENING: u8 = 18;
/// Runs kept as told, so none is said to have merged twice.
const TOLD: usize = 200;

/// What this machine keeps of its briefs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub on: bool,
    /// Its time of day, in minutes past midnight.
    pub at: u16,
    /// The last day that is settled: its brief came, or there was nothing
    /// to say, or it was too late to say it.
    pub day: Option<String>,
    /// When the last brief looked: what happened since is new.
    pub looked_ms: i64,
    /// The runs said to have merged or finished.
    pub told: Vec<String>,
    /// The last brief posted.
    pub latest: Option<Brief>,
}

impl Default for State {
    fn default() -> State {
        State {
            on: true,
            at: 8 * 60,
            day: None,
            looked_ms: 0,
            told: Vec::new(),
            latest: None,
        }
    }
}

/// What to do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    Not,
    /// Too late for today's: leave it to tomorrow's.
    Missed,
    Now,
}

fn local(ms: i64, offset: i32) -> OffsetDateTime {
    let zone = UtcOffset::from_whole_seconds(offset).unwrap_or(UtcOffset::UTC);
    OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .to_offset(zone)
}

fn ms(t: OffsetDateTime) -> i64 {
    t.unix_timestamp() * 1000
}

/// `date` as a day is written.
fn written(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// The day it is at `now_ms`, `offset` seconds from UTC.
pub fn day(now_ms: i64, offset: i32) -> String {
    written(local(now_ms, offset).date())
}

/// The moment `at` minutes past midnight on the day of `now_ms`, `days` on.
fn moment(now_ms: i64, offset: i32, at: u16, days: i64) -> i64 {
    let now = local(now_ms, offset);
    let midnight = now.replace_time(Time::MIDNIGHT) + Duration::days(days);
    ms(midnight) + i64::from(at) * MINUTE_MS
}

/// `8:00` or `08:00` as minutes past midnight.
pub fn minutes(text: &str) -> Option<u16> {
    let (h, m) = text.trim().split_once(':')?;
    let digits = |s: &str, most: usize| {
        (1..=most).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit())
    };
    if !digits(h, 2) || m.len() != 2 || !digits(m, 2) {
        return None;
    }
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Minutes past midnight as `08:00`.
pub fn clock(at: u16) -> String {
    format!("{:02}:{:02}", at / 60, at % 60)
}

/// Whether today's brief is due.
pub fn due(s: &State, now_ms: i64, offset: i32) -> Due {
    if !s.on || s.day.as_deref() == Some(day(now_ms, offset).as_str()) {
        return Due::Not;
    }
    match now_ms - moment(now_ms, offset, s.at, 0) {
        late if late < 0 => Due::Not,
        late if late > LATE_MS => Due::Missed,
        _ => Due::Now,
    }
}

/// When the next one comes, unless it is off.
pub fn next(s: &State, now_ms: i64, offset: i32) -> Option<i64> {
    if !s.on {
        return None;
    }
    let settled = s.day.as_deref() == Some(day(now_ms, offset).as_str());
    let today = moment(now_ms, offset, s.at, 0);
    if !settled && now_ms - today <= LATE_MS {
        return Some(today.max(now_ms));
    }
    Some(moment(now_ms, offset, s.at, 1))
}

/// `s` turned on or off, or moved to another time. When that time has
/// passed today the first one comes tomorrow, not this minute. Turned on
/// again, it starts from the night before its next one: what happened
/// while it was off is not saved up.
pub fn changed(s: &State, on: Option<bool>, at: Option<u16>, now_ms: i64, offset: i32) -> State {
    let mut to = s.clone();
    to.on = on.unwrap_or(s.on);
    to.at = at.unwrap_or(s.at);
    let back = to.on && !s.on;
    let tomorrow = moment(now_ms, offset, to.at, 0) <= now_ms;
    if (back || to.at != s.at) && tomorrow {
        to.day = Some(day(now_ms, offset));
    }
    if back {
        let from = if tomorrow {
            now_ms
        } else {
            evening(now_ms, offset)
        };
        to.looked_ms = s.looked_ms.max(from);
    }
    to
}

/// What a core with no brief yet starts from: nothing before now is news,
/// and the first one comes at the next time round.
pub fn first(now_ms: i64, offset: i32) -> State {
    let fresh = State {
        looked_ms: now_ms,
        ..State::default()
    };
    let past = moment(now_ms, offset, fresh.at, 0) <= now_ms;
    State {
        day: past.then(|| day(now_ms, offset)),
        ..fresh
    }
}

/// When the last night began, at `now_ms`.
fn evening(now_ms: i64, offset: i32) -> i64 {
    let today = moment(now_ms, offset, u16::from(EVENING) * 60, 0);
    if today <= now_ms {
        today
    } else {
        moment(now_ms, offset, u16::from(EVENING) * 60, -1)
    }
}

/// Since when a merge counts as overnight: the evening of the last look's
/// day, or yesterday's when that has not come yet.
pub fn night(s: &State, now_ms: i64, offset: i32) -> i64 {
    let after = moment(s.looked_ms, offset, u16::from(EVENING) * 60, 0);
    if after <= now_ms {
        after
    } else {
        evening(now_ms, offset)
    }
}

/// How a brief at `now_ms` says how far back it looks: the morning's, or
/// one asked for `by_hand`, when the night may be long over.
pub fn span(s: &State, now_ms: i64, offset: i32, by_hand: bool) -> Span {
    let since = local(night(s, now_ms, offset), offset).date();
    let days = (local(now_ms, offset).date() - since).whole_days();
    Span {
        new_since_ms: s.looked_ms,
        by_hand,
        words: match days {
            ..=0 if by_hand => "this evening".into(),
            1 if by_hand => "since last night".into(),
            ..=1 => "overnight".into(),
            2..=6 => format!("since {}", since.weekday()),
            _ => format!("since {} {}", &since.month().to_string()[..3], since.day()),
        },
    }
}

/// How many days ago `at_ms` was, by the calendar.
pub fn days_ago(at_ms: i64, now_ms: i64, offset: i32) -> i64 {
    (local(now_ms, offset).date() - local(at_ms, offset).date()).whole_days()
}

impl State {
    /// Today is settled at `now_ms`, with `brief` or with nothing to say.
    pub fn settle(&mut self, now_ms: i64, offset: i32, brief: Option<Brief>, told: Vec<String>) {
        self.day = Some(day(now_ms, offset));
        self.looked_ms = now_ms;
        self.tell(brief, told);
    }

    /// `brief` was posted, and `told` were said to have finished.
    pub fn tell(&mut self, brief: Option<Brief>, told: Vec<String>) {
        self.told.extend(told);
        let over = self.told.len().saturating_sub(TOLD);
        self.told.drain(..over);
        if brief.is_some() {
            self.latest = brief;
        }
    }
}

/// Whether this machine has been up long enough to brief from.
#[derive(Debug, Default)]
pub struct Awake {
    last_ms: Option<i64>,
    since_ms: i64,
}

impl Awake {
    /// Look at the clock; answers whether it has been awake for `settle`.
    pub fn look(&mut self, now_ms: i64, settle: i64) -> bool {
        let slept = self
            .last_ms
            .is_none_or(|last| !(0..=ASLEEP_MS).contains(&(now_ms - last)));
        if slept {
            self.since_ms = now_ms;
        }
        self.last_ms = Some(now_ms);
        now_ms - self.since_ms >= settle
    }

    /// The brief could not be made: wait as after a wake, then try again.
    pub fn again(&mut self) {
        self.since_ms = self.last_ms.unwrap_or(self.since_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detroit in winter.
    const EST: i32 = -5 * 3600;
    const HOUR: i64 = 3_600_000;

    /// `day` of December 2026 at `h`:`m` there. The 29th is a Tuesday.
    fn dec(day: i64, h: i64, m: i64) -> i64 {
        // 2026-12-01T05:00:00Z, midnight in Detroit.
        1_796_101_200_000 + (day - 1) * 24 * HOUR + h * HOUR + m * MINUTE_MS
    }

    fn after_mondays() -> State {
        State {
            day: Some("2026-12-28".into()),
            looked_ms: dec(28, 8, 0),
            ..State::default()
        }
    }

    #[test]
    fn it_comes_once_a_day_at_its_time() {
        let mut s = after_mondays();
        assert_eq!(due(&s, dec(29, 7, 59), EST), Due::Not);
        assert_eq!(due(&s, dec(29, 8, 0), EST), Due::Now);
        s.settle(dec(29, 8, 0), EST, None, vec![]);
        assert_eq!(due(&s, dec(29, 8, 1), EST), Due::Not, "a quiet day counts");
        assert_eq!(due(&s, dec(30, 8, 0), EST), Due::Now);
        s.on = false;
        assert_eq!(due(&s, dec(30, 8, 0), EST), Due::Not);
    }

    #[test]
    fn a_mac_asleep_then_gets_it_on_waking_unless_the_morning_is_gone() {
        let s = after_mondays();
        assert_eq!(due(&s, dec(29, 9, 40), EST), Due::Now);
        assert_eq!(
            due(&s, dec(29, 14, 0), EST),
            Due::Now,
            "the latest it comes"
        );
        assert_eq!(due(&s, dec(29, 14, 1), EST), Due::Missed);
        // Missed is not looked: the next one covers that day too.
        assert_eq!(span(&s, dec(30, 8, 0), EST, false).words, "since Monday");
    }

    #[test]
    fn a_new_time_never_brings_a_second_one_or_one_this_minute() {
        let now = dec(29, 10, 0);
        let mut told = after_mondays();
        told.settle(dec(29, 8, 0), EST, None, vec![]);
        let later = changed(&told, None, Some(11 * 60), now, EST);
        assert_eq!(next(&later, now, EST), Some(dec(30, 11, 0)));
        let off = State {
            on: false,
            ..after_mondays()
        };
        let on = changed(&off, Some(true), None, now, EST);
        assert_eq!(due(&on, now, EST), Due::Not);
        assert_eq!(next(&on, now, EST), Some(dec(30, 8, 0)));
        // Turned on before its time, it still comes today.
        let early = changed(&off, Some(true), None, dec(29, 7, 0), EST);
        assert_eq!(next(&early, dec(29, 7, 0), EST), Some(dec(29, 8, 0)));
        assert_eq!(next(&off, now, EST), None);
    }

    #[test]
    fn what_happened_while_it_was_off_is_not_saved_up() {
        let off = State {
            on: false,
            looked_ms: dec(8, 8, 0),
            ..after_mondays()
        };
        // Turned on after its time: from tonight, for tomorrow's.
        let on = changed(&off, Some(true), None, dec(29, 10, 0), EST);
        assert_eq!(night(&on, dec(30, 8, 0), EST), dec(29, 18, 0));
        assert_eq!(span(&on, dec(30, 8, 0), EST, false).words, "overnight");
        // Before it: from last night, for today's.
        let early = changed(&off, Some(true), None, dec(29, 7, 0), EST);
        let today = span(&early, dec(29, 8, 0), EST, false);
        assert_eq!(night(&early, dec(29, 8, 0), EST), dec(28, 18, 0));
        assert_eq!(today.new_since_ms, dec(28, 18, 0), "last night's is new");
        // Another time alone, or on when it was on, changes nothing of that.
        let moved = changed(&after_mondays(), Some(true), Some(540), dec(29, 7, 0), EST);
        assert_eq!(moved.looked_ms, after_mondays().looked_ms);
    }

    #[test]
    fn a_core_new_to_briefs_starts_with_the_next_one() {
        let s = first(dec(29, 15, 0), EST);
        assert!(s.on);
        assert_eq!(due(&s, dec(29, 15, 1), EST), Due::Not);
        assert_eq!(due(&s, dec(30, 8, 0), EST), Due::Now);
        assert_eq!(
            due(&first(dec(29, 6, 0), EST), dec(29, 8, 0), EST),
            Due::Now
        );
    }

    #[test]
    fn overnight_begins_the_evening_after_the_last_one() {
        let s = after_mondays();
        let now = dec(29, 8, 0);
        assert_eq!(night(&s, now, EST), dec(28, 18, 0));
        assert_eq!(span(&s, now, EST, false).words, "overnight");
        // A weekend away.
        assert_eq!(span(&s, dec(31, 8, 0), EST, false).words, "since Monday");
        let old = State {
            looked_ms: dec(8, 8, 0),
            ..after_mondays()
        };
        assert_eq!(span(&old, now, EST, false).words, "since Dec 8");
        // Asked for by hand after today's.
        let mut told = after_mondays();
        told.settle(now, EST, None, vec![]);
        let (noon, late) = (dec(29, 12, 0), dec(29, 21, 0));
        assert_eq!(night(&told, noon, EST), dec(28, 18, 0));
        assert_eq!(span(&told, noon, EST, true).words, "since last night");
        assert_eq!(span(&told, late, EST, true).words, "this evening");
    }

    #[test]
    fn times_are_read_strictly_and_written_with_two_digits() {
        assert_eq!(minutes("8:00"), Some(480));
        assert_eq!(minutes("07:30"), Some(450));
        assert_eq!(clock(450), "07:30");
        for bad in ["8", "24:00", "8:60", "8:0", "+8:00", "8:00 PM", "", ":30"] {
            assert_eq!(minutes(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_core_that_just_woke_looks_around_first() {
        let mut a = Awake::default();
        assert!(!a.look(0, SETTLE_MS));
        let mut t = 0;
        while t < SETTLE_MS {
            t += 2_000;
            assert_eq!(a.look(t, SETTLE_MS), t >= SETTLE_MS, "{t}");
        }
        // One that failed waits its turn again.
        a.again();
        assert!(!a.look(t + 2_000, SETTLE_MS));
        // The lid closed for an hour.
        t += HOUR;
        assert!(!a.look(t, SETTLE_MS));
        assert!(!a.look(t + 2_000, SETTLE_MS));
    }

    #[test]
    fn what_was_told_is_kept_but_not_forever() {
        let mut s = State::default();
        s.tell(None, (0..250).map(|n| format!("r-{n}")).collect());
        assert_eq!(s.told.len(), TOLD);
        assert_eq!(s.told.last().map(String::as_str), Some("r-249"));
    }
}
