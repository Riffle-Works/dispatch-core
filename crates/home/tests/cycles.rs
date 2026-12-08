//! The cycle schedule and burn-up, from values (lane H).

use home::cycles::stats::{Step, burn_up};
use home::cycles::{Schedule, Span, Weekday, day, iso, plan};
use home::model::StatusModel;
use serde_json::{Value, json};

fn schedule(config: &Value) -> Schedule {
    Schedule::from_config(&json!({ "cycles": config }))
        .unwrap()
        .unwrap()
}

fn spans(plan: &[Span]) -> Vec<(u64, String, String)> {
    plan.iter()
        .map(|s| (s.number, iso(s.start), iso(s.end)))
        .collect()
}

fn d(raw: &str) -> home::cycles::Date {
    day(raw).unwrap()
}

#[test]
fn the_config_reads_with_defaults_and_refuses_what_is_out_of_range() {
    let s = schedule(&json!({}));
    assert_eq!((s.length_weeks, s.cooldown_weeks, s.upcoming), (2, 0, 2));
    assert_eq!(s.start_day, Weekday::Monday);
    assert_eq!(
        schedule(&json!({ "startDay": "Wednesday" })).start_day,
        Weekday::Wednesday
    );
    assert!(Schedule::from_config(&json!({})).unwrap().is_none());
    assert!(
        Schedule::from_config(&json!({ "cycles": { "enabled": false } }))
            .unwrap()
            .is_none()
    );
    for bad in [
        json!({ "length": 0 }),
        json!({ "length": 9 }),
        json!({ "startDay": "someday" }),
        json!({ "start": "07/12/2026" }),
        json!({ "start": "9999-12-27" }),
    ] {
        assert!(Schedule::from_config(&json!({ "cycles": bad })).is_err());
    }
}

#[test]
fn the_first_cycle_starts_on_the_start_day_and_cooldown_spaces_the_rest() {
    // 2026-12-09 is a Wednesday.
    let s = schedule(&json!({ "length": 1, "cooldown": 1, "upcoming": 2 }));
    let p = plan(&s, &[], d("2026-12-09"));
    assert_eq!(
        spans(&p.create),
        [
            (1, "2026-12-07".into(), "2026-12-13".into()),
            (2, "2026-12-21".into(), "2026-12-27".into()),
            (3, "2027-01-04".into(), "2027-01-10".into()),
        ]
    );
    assert_eq!(p.into, Some(1));

    // A first day in the future: nothing current yet.
    let later = schedule(&json!({ "start": "2027-01-04" }));
    let p = plan(&later, &[], d("2026-12-09"));
    assert_eq!(p.create.len(), 2);
    assert_eq!(iso(p.create[0].start), "2027-01-04");
}

#[test]
fn ended_cycles_close_and_missed_ones_are_skipped() {
    let s = schedule(&json!({ "length": 2, "upcoming": 1 }));
    let made = plan(&s, &[], d("2026-12-07")).create;
    // Months later, with the core off in between.
    let p = plan(&s, &made, d("2027-03-10"));
    assert_eq!(p.close, [1, 2]);
    let first = p.create[0];
    assert_eq!(first.number, 3);
    assert!(first.holds(d("2027-03-10")), "{first:?}");
    assert_eq!(first.start.weekday(), Weekday::Monday);
    assert_eq!(p.into, Some(3));
}

#[test]
fn the_burn_up_counts_each_day_from_the_log() {
    let span = Span {
        number: 4,
        start: d("2026-12-07"),
        end: d("2026-12-20"),
        closed: false,
    };
    let ms = |date: &str, hour: i64| {
        d(date).midnight().assume_utc().unix_timestamp() * 1000 + hour * 3_600_000
    };
    let f = |v: Value| v.as_object().unwrap().clone();
    let (a, b, c, done) = (
        f(json!({ "cycle": 4, "status": "ready", "estimate": 2 })),
        f(json!({ "cycle": 4, "status": "working" })),
        f(json!({ "cycle": 5 })),
        f(json!({ "status": "landed" })),
    );
    let steps = [
        Step::Fields {
            at_ms: ms("2026-12-06", 9),
            task: "t-1",
            fields: &a,
        },
        Step::Fields {
            at_ms: ms("2026-12-07", 9),
            task: "t-2",
            fields: &b,
        },
        Step::Fields {
            at_ms: ms("2026-12-07", 9),
            task: "t-3",
            fields: &c,
        },
        Step::Fields {
            at_ms: ms("2026-12-08", 9),
            task: "t-1",
            fields: &done,
        },
        Step::Removed {
            at_ms: ms("2026-12-09", 9),
            task: "t-2",
        },
    ];
    let model = StatusModel::default();
    let days = burn_up(&steps, &span, d("2026-12-09"), &model);
    let rows: Vec<(usize, usize, usize, f64)> = days
        .iter()
        .map(|x| (x.scope, x.started, x.completed, x.completed_points))
        .collect();
    assert_eq!(rows, [(2, 1, 0, 0.0), (2, 1, 1, 2.0), (1, 0, 1, 2.0)]);
    assert_eq!(days[2].date, "2026-12-09");
}
