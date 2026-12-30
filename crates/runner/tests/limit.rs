//! An agent out of usage is told apart from other failures, with the time
//! its limit resets, from what Claude and Codex actually say.

use runner::limit::{Limit, usage_limit};
use time::{Date, Month, Time};

/// Wednesday 16 December 2026, 12:00 UTC: 7:00 in New York.
fn now() -> i64 {
    at(16, 12, 0)
}

/// That December's `day` at `h:m` UTC, in milliseconds.
fn at(day: u8, h: u8, m: u8) -> i64 {
    Date::from_calendar_date(2026, Month::December, day)
        .unwrap()
        .with_time(Time::from_hms(h, m, 0).unwrap())
        .assume_utc()
        .unix_timestamp()
        * 1000
}

/// This machine is in New York; the zones it knows.
fn offsets(zone: Option<&str>) -> Option<i32> {
    match zone {
        None | Some("America/New_York") => Some(-5 * 3600),
        Some("America/Los_Angeles") => Some(-8 * 3600),
        Some("UTC") => Some(0),
        Some(_) => None,
    }
}

fn resets(said: &str) -> Option<i64> {
    usage_limit(said, now(), &offsets)
        .unwrap_or_else(|| panic!("not read as out of usage: {said}"))
        .resets_at_ms
}

#[test]
fn claude_out_of_usage_is_read_with_when_it_resets() {
    assert_eq!(
        resets("Claude AI usage limit reached|1797458400"),
        Some(1_797_458_400_000)
    );
    // 4 PM in New York is 21:00 UTC.
    assert_eq!(
        resets("You've hit your limit · resets 4pm (America/New_York)"),
        Some(at(16, 21, 0))
    );
    assert_eq!(
        resets("5-hour limit reached ∙ resets 4pm"),
        Some(at(16, 21, 0))
    );
    // 4 PM in Los Angeles is midnight UTC.
    assert_eq!(
        resets("Claude usage limit reached. Your limit will reset at 4pm (America/Los_Angeles)."),
        Some(at(17, 0, 0))
    );
    // The next Monday, 9 AM in New York.
    assert_eq!(
        resets("Weekly limit reached ∙ resets Mon 9am"),
        Some(at(21, 14, 0))
    );
    // One model's own limit.
    assert_eq!(
        resets("You've hit your Fable limit · resets 4pm (America/New_York)"),
        Some(at(16, 21, 0))
    );
    // A time already past today is tomorrow's.
    assert_eq!(
        resets("Session limit reached ∙ resets 6am"),
        Some(at(17, 11, 0))
    );
    assert_eq!(
        resets("API Error: 429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\"}}"),
        None
    );
}

#[test]
fn codex_out_of_usage_is_read_with_when_it_resets() {
    assert_eq!(
        resets(
            "You've hit your usage limit. Upgrade to Pro (https://openai.com/chatgpt/pricing), \
             or try again in 2 hours 13 minutes."
        ),
        Some(now() + (2 * 60 + 13) * 60_000)
    );
    assert_eq!(
        resets("You've hit your usage limit. Try again in 4 days 21 hours 47 minutes."),
        Some(now() + ((4 * 24 + 21) * 60 + 47) * 60_000)
    );
    assert_eq!(
        resets("You've hit your usage limit. Try again at 8:39 PM."),
        Some(at(17, 1, 39))
    );
    assert_eq!(
        resets("You've hit your usage limit. Try again at Dec 18th, 2026 8:39 PM."),
        Some(at(19, 1, 39))
    );
    assert_eq!(
        resets("stream error: exceeded retry limit, last status: 429 Too Many Requests"),
        None
    );
    assert_eq!(
        resets("Quota exceeded. Check your plan and billing details."),
        None
    );
}

#[test]
fn a_time_in_an_unknown_zone_is_read_as_this_machines() {
    assert_eq!(
        resets("You've hit your limit · resets 4pm (Mars/Olympus_Mons)"),
        Some(at(16, 21, 0))
    );
    let unknown = usage_limit("resets 4pm · you've hit your limit", now(), &|_| None);
    assert_eq!(unknown, Some(Limit { resets_at_ms: None }));
}

#[test]
fn other_failures_are_not_out_of_usage() {
    for said in [
        "the tests failed",
        "Not logged in · Please run /login",
        "error_max_turns",
        "the agent exited with code 1",
    ] {
        assert_eq!(usage_limit(said, now(), &offsets), None, "{said}");
    }
}

#[test]
fn when_it_resets_reads_as_a_time_of_day() {
    use runner::limit::resets_words;
    let ny = Some(-5 * 3600);
    assert_eq!(
        resets_words(at(16, 21, 0), now(), ny).as_deref(),
        Some("4:00 PM")
    );
    assert_eq!(
        resets_words(at(21, 14, 5), now(), ny).as_deref(),
        Some("Mon 21 Dec, 9:05 AM")
    );
    assert_eq!(
        resets_words(at(16, 12, 30), now(), None).as_deref(),
        Some("12:30 PM UTC")
    );
}
