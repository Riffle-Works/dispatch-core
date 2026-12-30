use super::*;
use crate::methods::overseer::flag::{self, RunRef, RunView};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_796_000_000_000;

fn look(told: &[String]) -> Look<'_> {
    Look {
        now_ms: NOW,
        offset: 0,
        night_ms: NOW - DAY / 2,
        told,
    }
}

fn the_run() -> RunRef {
    RunRef {
        id: "r-1".into(),
        project: "p-1".into(),
        task: "t-1".into(),
        key: Some("STO-1".into()),
        project_name: Some("storefront".into()),
    }
}

/// A run as the store reads it, in `state`, with `more` over it.
pub(crate) fn run(state: &str, more: &serde_json::Value) -> Run {
    let none = serde_json::json!({ "costUsd": 0.0, "turns": 0, "tokens": 0 });
    let mut v = serde_json::json!({
        "id": "r-1", "project": "p-1", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "auto", "state": state, "phase": null, "round": 0, "session": null,
        "agentSession": null, "costUsd": 0.0, "turns": 1, "tokens": 0,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "s" },
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null, "model": null,
        "usage": { "work": none, "reviews": none, "review": none },
        "createdAtMs": 1, "updatedAtMs": NOW - 1000,
    });
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn pr(ci: Option<&str>) -> serde_json::Value {
    serde_json::json!({ "pr": {
        "number": 212, "url": "u", "base": "main", "state": "open", "pushed": "s",
        "ci": ci, "openedAtMs": NOW - 1000,
    } })
}

/// The items a run in `state` makes, at `at`.
fn items(state: &str, open: bool, at: i64) -> Vec<Waiting> {
    flag::run(
        &the_run(),
        &RunView {
            state: state.into(),
            pr: open.then_some(212),
            pr_open: open,
            opened_at_ms: at,
            updated_at_ms: at,
            ..RunView::default()
        },
    )
}

fn says(w: &Waiting, r: &Run) -> Option<(Kind, String)> {
    entry(w, Some(r), &look(&[])).map(|e| (e.kind, e.say))
}

#[test]
fn a_pull_request_waits_only_while_no_agent_works_on_it() {
    let w = &items("pr-open", true, NOW - 1000)[0];
    let said = |state, ci| says(w, &run(state, &pr(ci)));
    assert_eq!(
        said("pr-open", Some("success")),
        Some((Kind::Pr, "PR #212, CI passed".into()))
    );
    assert_eq!(said("pr-open", None), Some((Kind::Pr, "PR #212".into())));
    assert_eq!(
        said("pr-open", Some("failure")),
        Some((Kind::Failed, "PR #212, CI failed on GitHub".into()))
    );
    assert_eq!(said("fixing", Some("success")), None, "its agent has it");
}

#[test]
fn a_failure_says_why_in_a_line() {
    let checks = serde_json::json!({ "checks": [
        { "name": "lint", "command": "l", "ok": true },
        { "name": "cargo test", "command": "t", "ok": false, "output": "…" },
    ] });
    let w = &items("checks-failed", false, NOW)[0];
    assert_eq!(
        says(w, &run("checks-failed", &checks)),
        Some((Kind::Failed, "Check failed: cargo test".into()))
    );
    let w = &items("failed", false, NOW)[0];
    let why = serde_json::json!({ "reason": "the agent exited\nwith code 1" });
    assert_eq!(
        says(w, &run("failed", &why)),
        Some((Kind::Failed, "Failed: the agent exited with code 1".into()))
    );
    assert_eq!(
        says(w, &run("failed", &serde_json::json!({}))),
        Some((Kind::Failed, "Failed".into()))
    );
}

#[test]
fn what_waited_for_days_says_how_long() {
    let w = &items("pr-open", true, NOW - 3 * DAY)[0];
    assert_eq!(
        says(w, &run("pr-open", &pr(None))),
        Some((Kind::Pr, "PR #212, waiting 3 days".into()))
    );
    let w = &items("failed", false, NOW - 2 * DAY)[0];
    assert_eq!(
        says(w, &run("failed", &serde_json::json!({}))),
        Some((Kind::Failed, "Failed, 2 days ago".into()))
    );
}

#[test]
fn a_report_is_told_once_and_only_the_night_it_came() {
    let w = &items("reported", false, NOW - 1000)[0];
    let r = run("landed", &serde_json::json!({ "reported": true }));
    let kind = |w: &Waiting, told: &[String]| entry(w, Some(&r), &look(told)).map(|e| e.kind);
    assert_eq!(kind(w, &[]), Some(Kind::Report));
    assert_eq!(kind(w, &["r-1".into()]), None);
    assert_eq!(kind(&items("reported", false, NOW - DAY)[0], &[]), None);
}

#[test]
fn a_task_shows_once_under_what_matters_most() {
    let w = |kind: Kind, item: &str| Entry {
        kind,
        item: Some(item.into()),
        project: Some("p-1".into()),
        task: Some("t-1".into()),
        run: Some("r-1".into()),
        key: None,
        title: "T".into(),
        project_name: None,
        pr: None,
        say: String::new(),
        at_ms: 0,
    };
    let kept = once(vec![
        w(Kind::Pr, "a"),
        w(Kind::Ask, "b"),
        w(Kind::Stuck, "c"),
    ]);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].kind, Kind::Ask);
    // What names no task is never folded into another.
    let loose = |item: &str| Entry {
        task: None,
        ..w(Kind::Ask, item)
    };
    assert_eq!(once(vec![loose("a"), loose("b")]).len(), 2);
}
