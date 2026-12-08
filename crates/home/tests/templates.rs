//! Templates and their schedules, from values (lane L).

use home::templates::{Recurrence, day, due, fill, iso};
use serde_json::json;

fn on(schedule: &serde_json::Value, last: Option<&str>, today: &str) -> Option<String> {
    let r = Recurrence::from_value(schedule).unwrap();
    due(&r, last.and_then(day), day(today).unwrap()).map(iso)
}

#[test]
fn a_weekly_schedule_is_due_once_for_each_week() {
    let friday = json!({ "every": "week", "on": "Friday" });
    // 2026-12-11 is a Friday.
    assert_eq!(
        on(&friday, None, "2026-12-11").as_deref(),
        Some("2026-12-11")
    );
    assert_eq!(
        on(&friday, None, "2026-12-15").as_deref(),
        Some("2026-12-11")
    );
    assert_eq!(on(&friday, Some("2026-12-11"), "2026-12-17"), None);
    assert_eq!(
        on(&friday, Some("2026-12-11"), "2026-12-18").as_deref(),
        Some("2026-12-18")
    );
    let later = json!({ "every": "week", "on": "friday", "start": "2027-01-01" });
    assert_eq!(on(&later, None, "2026-12-18"), None);
}

#[test]
fn daily_and_monthly_schedules_fall_on_their_days() {
    let daily = json!({ "every": "day" });
    assert_eq!(on(&daily, Some("2026-12-10"), "2026-12-10"), None);
    assert_eq!(
        on(&daily, Some("2026-12-10"), "2026-12-11").as_deref(),
        Some("2026-12-11")
    );
    let end = json!({ "every": "month", "on": 31 });
    assert_eq!(on(&end, None, "2027-02-28").as_deref(), Some("2027-02-28"));
    assert_eq!(on(&end, None, "2027-02-27").as_deref(), Some("2027-01-31"));
    assert_eq!(on(&end, Some("2027-01-31"), "2027-02-27"), None);
    let first = json!({ "every": "month" });
    assert_eq!(
        on(&first, None, "2027-01-15").as_deref(),
        Some("2027-01-01")
    );
}

#[test]
fn bad_schedules_are_refused_and_a_title_takes_the_date() {
    for bad in [
        json!({ "every": "fortnight" }),
        json!({ "every": "week", "on": "someday" }),
        json!({ "every": "month", "on": 0 }),
        json!({ "every": "day", "on": 3 }),
        json!({ "every": "day", "start": "9999-12-31" }),
    ] {
        assert!(Recurrence::from_value(&bad).is_err(), "{bad}");
    }
    let over = json!({ "priority": "high" });
    let filled = fill(
        &json!({ "title": "Standup {date}", "priority": "low" }),
        over.as_object(),
        "2026-12-11",
    );
    assert_eq!(filled["title"], "Standup 2026-12-11");
    assert_eq!(filled["priority"], "high");
}
