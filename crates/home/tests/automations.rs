//! Automations: their shape, their triggers and cron schedules, from values.

use home::automations::{Cron, Happened, Pr, Trigger, check};
use serde_json::{Value, json};

/// 2026-12-11T02:00:00Z.
const TWO_AM: i64 = 1_796_954_400_000;
const MINUTE: i64 = 60_000;

fn automation(trigger: &Value) -> Value {
    json!({ "name": "Nightly triage", "trigger": trigger,
            "instructions": "Triage new tasks.", "grants": ["edit-task"], "enabled": true })
}

#[test]
fn an_automation_needs_a_name_instructions_and_a_trigger_that_parses() {
    let good = automation(&json!({ "on": "schedule", "cron": "0 2 * * *" }));
    assert_eq!(check(good.as_object().unwrap()), Ok(()));
    for (bad, why) in [
        (json!({ "on": "schedule", "cron": "61 * * * *" }), "minute"),
        (json!({ "on": "schedule" }), "cron"),
        (json!({ "on": "task.deleted" }), "trigger"),
        (json!("nightly"), "trigger"),
    ] {
        let err = check(automation(&bad).as_object().unwrap()).unwrap_err();
        assert!(err.contains(why), "{err}");
    }
    let mut nameless = automation(&json!({ "on": "pr.merged" }));
    nameless["name"] = json!(" ");
    assert!(check(nameless.as_object().unwrap()).is_err());
    let mut wordless = automation(&json!({ "on": "pr.merged" }));
    wordless["instructions"] = json!("");
    assert!(check(wordless.as_object().unwrap()).is_err());
    let mut grants = automation(&json!({ "on": "pr.merged" }));
    grants["grants"] = json!("edit-task");
    assert!(check(grants.as_object().unwrap()).is_err());
    let mut capped = automation(&json!({ "on": "pr.merged" }));
    capped["maxPerHour"] = json!(0);
    assert!(check(capped.as_object().unwrap()).is_err());
}

#[test]
fn a_cron_schedule_matches_its_minutes_in_utc() {
    let nightly = Cron::parse("0 2 * * *").unwrap();
    assert!(nightly.at(TWO_AM));
    assert!(!nightly.at(TWO_AM + MINUTE));
    let every_15 = Cron::parse("*/15 * * * *").unwrap();
    assert!(every_15.at(TWO_AM + 15 * MINUTE));
    assert!(!every_15.at(TWO_AM + 16 * MINUTE));
    // 2026-12-11 is a Friday: day 5, and 7 is Sunday like 0.
    assert!(Cron::parse("0 2 * * 1-5").unwrap().at(TWO_AM));
    assert!(!Cron::parse("0 2 * * 0,6").unwrap().at(TWO_AM));
    assert!(Cron::parse("0 2 11 12 *").unwrap().at(TWO_AM));
    assert!(Cron::parse("@daily").unwrap().at(TWO_AM - 2 * 60 * MINUTE));
    for bad in [
        "",
        "* * * *",
        "a * * * *",
        "*/0 * * * *",
        "5-1 * * * *",
        "* 24 * * *",
    ] {
        assert!(Cron::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_schedule_is_due_once_for_each_matching_minute_since_it_last_looked() {
    let nightly = Cron::parse("0 2 * * *").unwrap();
    assert!(nightly.due(TWO_AM - MINUTE, TWO_AM));
    assert!(
        !nightly.due(TWO_AM, TWO_AM + 30_000),
        "already looked at 02:00"
    );
    assert!(!nightly.due(TWO_AM + MINUTE, TWO_AM + 60 * MINUTE));
    // Missed while the core was off: one firing, not one per missed day.
    assert!(nightly.due(TWO_AM - 3 * 24 * 60 * MINUTE, TWO_AM + 5 * MINUTE));
}

fn trigger(v: &Value) -> Trigger {
    Trigger::from_value(v).unwrap()
}

#[test]
fn each_trigger_matches_only_what_it_names() {
    let created = Happened::TaskCreated {
        task: "t-1".into(),
        triage: false,
        from: None,
    };
    let triaged = Happened::TaskCreated {
        task: "t-2".into(),
        triage: true,
        from: Some("slack:C1/17.01".into()),
    };
    let done = Happened::StatusChanged {
        task: "t-1".into(),
        to: "done".into(),
        triage: false,
    };
    let merged = Happened::Pr {
        pr: Pr::Merged,
        run: "r-1".into(),
        number: 7,
    };
    let comment = Happened::Pr {
        pr: Pr::ReviewComment,
        run: "r-1".into(),
        number: 7,
    };

    let on = |v: Value, h: &Happened| trigger(&v).matches(h);
    assert!(on(json!({ "on": "task.created" }), &created));
    assert!(on(json!({ "on": "task.created" }), &triaged));
    assert!(!on(json!({ "on": "task.created" }), &done));
    assert!(on(json!({ "on": "task.status" }), &done));
    assert!(on(json!({ "on": "task.status", "to": "Done" }), &done));
    assert!(!on(json!({ "on": "task.status", "to": "review" }), &done));
    assert!(on(json!({ "on": "task.triage" }), &triaged));
    assert!(!on(json!({ "on": "task.triage" }), &created));
    assert!(on(json!({ "on": "pr.merged" }), &merged));
    assert!(!on(json!({ "on": "pr.merged" }), &comment));
    assert!(on(json!({ "on": "pr.reviewComment" }), &comment));
    assert!(!on(json!({ "on": "pr.opened" }), &merged));
    assert!(on(json!({ "on": "slack.message" }), &triaged));
    assert!(on(
        json!({ "on": "slack.message", "channel": "C1" }),
        &triaged
    ));
    assert!(!on(
        json!({ "on": "slack.message", "channel": "C2" }),
        &triaged
    ));
    assert!(!on(json!({ "on": "slack.message" }), &created));
    let nightly = json!({ "on": "schedule", "cron": "0 2 * * *" });
    for h in [&created, &triaged, &done, &merged, &comment] {
        assert!(
            !on(nightly.clone(), h),
            "a schedule fires on the clock only"
        );
    }
}

#[test]
fn what_happened_reads_as_one_line() {
    let merged = Happened::Pr {
        pr: Pr::Merged,
        run: "r-1".into(),
        number: 7,
    };
    assert_eq!(merged.describe(), "pull request #7 (run r-1) was merged");
    let done = Happened::StatusChanged {
        task: "t-1".into(),
        to: "done".into(),
        triage: false,
    };
    assert_eq!(done.describe(), "task t-1 moved to `done`");
}
