//! `run.list --brief`: a brief is the run's own JSON with fields left out,
//! for every state and however old the stored document is.

use kernel::store::Store;
use runner::brief::{RunBrief, list};
use runner::model::{Run, Usages};
use runner::store::{MIGRATIONS, Spec, insert};
use serde_json::{Value, json};

const STATES: [&str; 15] = [
    "starting",
    "working",
    "fixing",
    "waiting",
    "checking",
    "browsing",
    "checks-failed",
    "reviewing",
    "ready",
    "pr-open",
    "landed",
    "closed",
    "failed",
    "interrupted",
    "stopped",
];

/// A run with every bulky field filled.
fn full(id: usize, state: &str) -> Value {
    let long = "a line a check printed \"quoted\" \\ é\n".repeat(200);
    let mut d = json!({
        "id": format!("r-{id}"), "project": "p", "task": format!("t-{id}"), "agent": "claude",
        "adapter": "claude", "mode": "auto", "state": state, "phase": null, "round": 1,
        "session": null, "agentSession": "a", "costUsd": 1.5, "turns": 9, "tokens": 9,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": ["src/a.rs"],
        "reason": "it said \"no\"", "approvedTools": ["Bash"], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": "opus",
        "context": long, "verdict": long, "createdAtMs": 0, "updatedAtMs": id
    });
    d["pr"] = json!({ "number": 7, "url": "https://x.test/7", "base": "main", "state": "open",
        "pushed": "a", "openedAtMs": 1 });
    d["checks"] = json!([
        { "name": "test", "command": "make test", "ok": false, "output": long },
        { "name": "lint", "command": "make lint", "ok": true },
    ]);
    d["security"] = json!({ "head": "a", "round": 1, "model": null, "effort": "medium",
        "status": "done", "error": null, "atMs": 1, "findings": [
            { "severity": "high", "title": "t", "file": "f", "line": 1, "why": long, "fix": "x" },
        ] });
    d
}

/// A run as cores stored it before pull requests, checks and security.
fn old(id: usize, state: &str) -> Value {
    let mut d = full(id, state);
    for k in ["pr", "checks", "security", "context", "verdict"] {
        d.as_object_mut().unwrap().remove(k);
    }
    d["reason"] = Value::Null;
    d
}

/// Every value in `part` is in `whole`, at the same place.
fn within(part: &Value, whole: &Value) -> bool {
    match (part, whole) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|w| within(v, w))),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(v, w)| within(v, w))
        }
        _ => part == whole,
    }
}

fn stored(documents: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let store = Store::open_in_memory(MIGRATIONS).unwrap();
    let mut wholes = Vec::new();
    for d in documents {
        let run: Run = serde_json::from_value(d.clone()).unwrap();
        insert(store.conn(), &run, &Spec::default()).unwrap();
        wholes.push(serde_json::to_value(&run).unwrap());
    }
    let briefs: Vec<RunBrief> = list(store.conn()).unwrap();
    let briefs = briefs
        .iter()
        .map(|b| serde_json::to_value(b).unwrap())
        .collect();
    (briefs, wholes)
}

#[test]
fn a_brief_is_its_run_with_fields_left_out() {
    let documents: Vec<Value> = STATES
        .iter()
        .enumerate()
        .flat_map(|(i, s)| [full(2 * i, s), old(2 * i + 1, s)])
        .collect();
    let (briefs, wholes) = stored(&documents);
    assert_eq!(briefs.len(), wholes.len());
    for (brief, whole) in briefs.iter().zip(&wholes) {
        assert!(within(brief, whole), "{brief:#}\nis not within\n{whole:#}");
    }
    assert_eq!(
        briefs[0],
        json!({
            "id": "r-0", "project": "p", "task": "t-0", "agent": "claude", "state": "starting",
            "reason": "it said \"no\"", "pr": { "number": 7, "url": "https://x.test/7" },
            "checks": [{ "name": "test", "ok": false }, { "name": "lint", "ok": true }],
            "security": { "status": "done", "findings": [{ "severity": "high" }] },
            "updatedAtMs": 0
        })
    );
    assert_eq!(
        briefs[1],
        json!({ "id": "r-1", "project": "p", "task": "t-1", "agent": "claude",
            "state": "starting", "updatedAtMs": 1 })
    );
}

#[test]
fn a_state_word_from_before_reads_as_todays() {
    let words = [
        ("verifying", "checking"),
        ("queued", "ready"),
        ("merging", "ready"),
        ("needs-person", "stopped"),
    ];
    let documents: Vec<Value> = words
        .iter()
        .enumerate()
        .map(|(i, (was, _))| full(i, was))
        .collect();
    let (briefs, wholes) = stored(&documents);
    for ((brief, whole), (_, now)) in briefs.iter().zip(&wholes).zip(words) {
        assert_eq!(
            (&brief["state"], &whole["state"]),
            (&json!(now), &json!(now))
        );
    }
}

#[test]
fn no_runs_is_an_empty_list() {
    assert_eq!(stored(&[]).0, Vec::<Value>::new());
}
