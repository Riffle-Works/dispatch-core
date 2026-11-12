//! Calendar days as `YYYY-MM-DD`. Every operation works on whole dates, so
//! no result depends on the host's timezone.

use time::{Date, Duration, Month, OffsetDateTime};

/// Milliseconds in a day of elapsed time.
pub const DAY_MS: i64 = 86_400_000;

/// A real calendar date from `YYYY-MM-DD`, or the date part of an ISO time.
pub fn parse(raw: &str) -> Option<Date> {
    let head = raw.get(..10)?;
    let mut parts = head.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    if raw.len() > 10 && !raw[10..].starts_with('T') {
        return None;
    }
    let month = Month::try_from(m.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()
}

/// A stored day in the planning's form: `YYYY-MM-DD`, or `None` when the
/// value is not a calendar date (the rubric then reports it missing).
pub fn day(raw: &str) -> Option<String> {
    parse(raw).map(format)
}

pub fn format(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// Whole days from `earlier` to `later`; negative when `later` is before.
/// Both must be calendar dates.
pub fn diff(later: &str, earlier: &str) -> Option<i64> {
    Some((parse(later)? - parse(earlier)?).whole_days())
}

/// `date` plus `days` (negative goes back); `None` past the calendar's
/// range, never a panic.
pub fn add(date: &str, days: i64) -> Option<String> {
    let span = Duration::seconds(days.checked_mul(86_400)?);
    parse(date).and_then(|d| d.checked_add(span)).map(format)
}

/// The UTC calendar day at `now_ms`.
pub fn today(now_ms: i64) -> String {
    let date = OffsetDateTime::from_unix_timestamp(now_ms.div_euclid(1000))
        .map_or(OffsetDateTime::UNIX_EPOCH.date(), OffsetDateTime::date);
    format(date)
}

/// Milliseconds since the epoch of an RFC 3339 time.
pub fn instant_ms(raw: &str) -> Option<i64> {
    let t = OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// "Oct 28, 2026", from a fixed English table so it reads the same anywhere.
pub fn display(raw: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    parse(raw).map_or_else(
        || raw.to_owned(),
        |d| {
            let month = MONTHS[usize::from(u8::from(d.month())) - 1];
            format!("{month} {}, {}", d.day(), d.year())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_instants_read_as_calendar_dates() {
        assert_eq!(day("2026-10-28").as_deref(), Some("2026-10-28"));
        assert_eq!(
            day("2026-10-28T23:59:00.000Z").as_deref(),
            Some("2026-10-28")
        );
        for bad in ["2026-02-30", "2026-1-01", "soon", "2026-10-28x", ""] {
            assert_eq!(day(bad), None, "{bad}");
        }
    }

    #[test]
    fn differences_and_sums_cross_months_and_years() {
        assert_eq!(diff("2026-03-01", "2026-02-27"), Some(2));
        assert_eq!(diff("2026-01-01", "2026-01-03"), Some(-2));
        assert_eq!(add("2026-12-30", 3).as_deref(), Some("2027-01-02"));
        assert_eq!(add("2026-03-01", -1).as_deref(), Some("2026-02-28"));
        for huge in [i64::MAX, i64::MIN, 10_000_000] {
            assert_eq!(add("2026-03-01", huge), None, "{huge} days");
        }
    }

    #[test]
    fn today_is_the_utc_day_and_display_is_fixed_english() {
        assert_eq!(today(0), "1970-01-01");
        assert_eq!(today(DAY_MS - 1), "1970-01-01");
        assert_eq!(display("2026-10-08"), "Oct 8, 2026");
        assert_eq!(display("later"), "later");
    }
}
