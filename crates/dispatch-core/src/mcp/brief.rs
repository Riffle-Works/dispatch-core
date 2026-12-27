//! What the list tools tell an agent. The core answers with the whole of
//! every task and run, for clients that show them; an agent choosing among
//! them pays for each byte in its context. So a list keeps what is acted on
//! (names, status, blockers, holders, declared paths, failing checks, what
//! waits) and leaves the rest to `task_get` and `run_outcome`. Values in,
//! values out; only the MCP's answers change, never the core's.

use serde_json::{Map, Value, json};

/// Up to this many tasks, each says what it is `about`; a longer list is
/// told apart by titles.
const ABOUT_MOST: usize = 100;
/// How long an `about`, a reason and a text field may be.
const ABOUT_CHARS: usize = 100;
const TEXT_CHARS: usize = 300;

/// Task fields only a screen or the core's own rules read.
const TASK_LEAVES_OUT: &[&str] = &[
    "attachments",
    "body",
    "color",
    "created",
    "creator",
    "icon",
    "links",
    "movedFrom",
    "number", // in the key
    "reminders",
    "sortOrder",
    "subscribers",
    "updated",
];

/// Run fields a list shows as they are.
const RUN_KEEPS: &[&str] = &[
    "id",
    "project",
    "task",
    "agent",
    "model",
    "state",
    "phase",
    "session",
    "failure",
    "asked",
    "waitingOn",
    "createdAtMs",
    "machine",
    "unreachableSinceMs",
];

/// Run fields `run.outcome` already answers with, some under other names.
const RUN_IN_OUTCOME: &[&str] = &[
    "id",
    "project",
    "task",
    "state",
    "reason",
    "waitingOn",
    "costUsd",
    "checks",
    "verdict",
];

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

/// `text` cut to `most` characters, with `…` where it was cut.
fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// `v` with a long text cut short; lists stay whole.
fn short(v: &Value) -> Value {
    v.as_str()
        .map_or_else(|| v.clone(), |s| Value::from(cut(s, TEXT_CHARS)))
}

/// The first words of a task's description, past its headings.
fn about(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'));
    cut(line.unwrap_or_default(), ABOUT_CHARS)
}

fn task(t: &Value, with_about: bool) -> Value {
    let mut out = Map::new();
    for key in ["id", "key", "blocks", "subIssues", "pending"] {
        if !is_empty(&t[key]) {
            out.insert(key.into(), t[key].clone());
        }
    }
    let fields: Map<String, Value> = t["fields"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, v)| {
            let usual = matches!(
                (name.as_str(), v.as_str()),
                ("kind", Some("task")) | ("priority" | "assignee", Some("none"))
            );
            !usual && !is_empty(v) && !TASK_LEAVES_OUT.contains(&name.as_str())
        })
        .map(|(name, v)| (name.clone(), short(v)))
        .collect();
    out.insert("fields".into(), Value::Object(fields));
    if with_about {
        let about = about(t["fields"]["body"].as_str().unwrap_or_default());
        if !about.is_empty() {
            out.insert("about".into(), Value::from(about));
        }
    }
    Value::Object(out)
}

/// `task.list`'s answer as `task_list` gives it.
pub fn tasks(answer: Value) -> Value {
    let Some(list) = answer["tasks"].as_array() else {
        return answer;
    };
    let with_about = list.len() <= ABOUT_MOST;
    json!({
        "count": list.len(),
        "tasks": list.iter().map(|t| task(t, with_about)).collect::<Vec<_>>(),
    })
}

fn run(r: &Value) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, v: Value| {
        if !is_empty(&v) {
            out.insert(key.into(), v);
        }
    };
    for key in RUN_KEEPS {
        put(key, r[*key].clone());
    }
    put("reason", short(&r["reason"]));
    // Whole, however long: an overlap left out would go unseen.
    put("writes", r["writes"].clone());
    put("branch", r["worktree"]["branch"].clone());
    put("preview", r["preview"]["url"].clone());
    let list = |v: &Value, of: &dyn Fn(&Value) -> Value| -> Value {
        v.as_array().into_iter().flatten().map(of).collect()
    };
    put(
        "checks",
        list(&r["checks"], &|c| {
            let mut check = json!({ "name": c["name"], "ok": c["ok"] });
            if c["timedOut"] == true {
                check["timedOut"] = json!(true);
            }
            check
        }),
    );
    let pr = &r["pr"];
    if pr.is_object() {
        let mut shown = json!({ "number": pr["number"], "url": pr["url"], "state": pr["state"] });
        for key in ["ci", "movedTo"] {
            if !is_empty(&pr[key]) {
                shown[key] = pr[key].clone();
            }
        }
        put("pr", shown);
    }
    let s = &r["security"];
    if s.is_object() {
        let found = list(&s["findings"], &|f| {
            json!({ "severity": f["severity"], "title": short(&f["title"]),
                    "file": f["file"], "line": f["line"] })
        });
        let mut shown = json!({ "status": s["status"], "findings": found });
        if !is_empty(&s["error"]) {
            shown["error"] = short(&s["error"]);
        }
        put("security", shown);
    }
    Value::Object(out)
}

/// `run.list`'s answer as `run_list` gives it.
pub fn runs(mut answer: Value) -> Value {
    let Some(list) = answer["runs"].as_array() else {
        return answer;
    };
    let (count, runs) = (list.len(), list.iter().map(run).collect::<Vec<_>>());
    answer["runs"] = Value::Array(runs);
    answer["count"] = json!(count);
    answer
}

/// `run.outcome`'s answer with the rest of the run beside it, so that all a
/// list leaves out is here.
pub fn outcome(mut answer: Value, run: &Value) -> Value {
    let more: Map<String, Value> = run
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, v)| !is_empty(v) && !RUN_IN_OUTCOME.contains(&name.as_str()))
        .map(|(name, v)| (name.clone(), v.clone()))
        .collect();
    if answer.is_object() && !more.is_empty() {
        answer["more"] = Value::Object(more);
    }
    answer
}

/// `overseer.attention`'s answer with each failed check's output cut to
/// what names the failure.
pub fn attention(mut answer: Value) -> Value {
    let Some(items) = answer.get_mut("items").and_then(Value::as_array_mut) else {
        return answer;
    };
    for item in items.iter_mut() {
        if let Some(text) = item["outcome"]["text"].as_str() {
            item["outcome"]["text"] = Value::from(runner::outcome::brief(text));
        }
    }
    let count = items.len();
    answer["count"] = json!(count);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_keeps_what_is_acted_on_and_its_long_paths_whole() {
        let writes: Vec<String> = (0..400).map(|n| format!("src/f{n}.rs")).collect();
        let t = json!({ "project": "p-1", "id": "t-1", "key": "P-1", "blocks": ["t-9"],
            "pending": false, "records": [], "revs": { "title": 3 },
            "fields": { "title": "T", "body": "## Description\n\nFix it.\n", "status": "ready",
                "kind": "milestone", "priority": "none", "assignee": "human:me",
                "blockedBy": ["t-2"], "parent": null, "writes": writes, "sortOrder": 4,
                "added later": "x".repeat(1000) } });
        let got = tasks(json!({ "tasks": [t.clone()] }));
        let (one, f) = (&got["tasks"][0], &got["tasks"][0]["fields"]);
        assert_eq!(one["about"], "Fix it.");
        assert_eq!(one["blocks"], json!(["t-9"]));
        for key in ["title", "status", "kind", "assignee", "blockedBy", "writes"] {
            assert_eq!(f[key], t["fields"][key], "{key}");
        }
        for gone in ["body", "priority", "parent", "sortOrder"] {
            assert!(f.get(gone).is_none(), "{gone}");
        }
        let later = f["added later"].as_str().unwrap();
        assert!(later.ends_with('…'), "a field unknown here shows, cut");
    }

    #[test]
    fn a_long_list_counts_every_task_and_drops_only_the_about() {
        let t = json!({ "id": "t-1", "fields": { "title": "T", "body": "Fix it." } });
        let of = |n: usize| tasks(json!({ "tasks": vec![t.clone(); n] }));
        assert_eq!(of(ABOUT_MOST)["tasks"][0]["about"], "Fix it.");
        let long = of(ABOUT_MOST + 1);
        assert!(long["tasks"][0].get("about").is_none());
        assert_eq!(long["count"], ABOUT_MOST + 1);
        assert_eq!(long["tasks"].as_array().unwrap().len(), ABOUT_MOST + 1);
        assert_eq!(of(0), json!({ "count": 0, "tasks": [] }));
    }

    #[test]
    fn everything_a_run_list_leaves_out_is_in_its_outcome() {
        let finding = json!({ "severity": "high", "title": "Open link", "file": "a.rs",
                              "line": 4, "why": "anyone can", "fix": "check it" });
        let whole = json!({ "id": "r-1", "project": "p-1", "task": "t-1", "state": "waiting",
            "reason": "asked", "asked": ["m-1"], "waitingOn": ["m-2"], "writes": ["src/**"],
            "worktree": { "path": "/w", "branch": "b" }, "context": "Mind the tests",
            "pr": { "number": 3, "url": "u", "state": "open", "ci": "failure", "seen": ["1"] },
            "checks": [{ "name": "t", "command": "c", "ok": false, "timedOut": true,
                         "output": "long" }],
            "security": { "status": "done", "head": "abc", "findings": [finding] },
            "verdict": "fine", "costUsd": 0.1, "usage": { "work": { "turns": 2 } } });
        let listed = runs(json!({ "runs": [whole.clone()], "unreachable": ["m"] }));
        assert_eq!(listed["unreachable"], json!(["m"]));
        assert_eq!(
            listed["runs"][0],
            json!({ "id": "r-1", "project": "p-1", "task": "t-1", "state": "waiting",
                "reason": "asked", "asked": ["m-1"], "waitingOn": ["m-2"], "writes": ["src/**"],
                "branch": "b", "checks": [{ "name": "t", "ok": false, "timedOut": true }],
                "pr": { "number": 3, "url": "u", "state": "open", "ci": "failure" },
                "security": { "status": "done", "findings": [{ "severity": "high",
                    "title": "Open link", "file": "a.rs", "line": 4 }] } })
        );
        let more = outcome(json!({ "run": "r-1" }), &whole)["more"].clone();
        for (key, v) in whole.as_object().unwrap() {
            assert!(
                RUN_IN_OUTCOME.contains(&key.as_str()) || &more[key] == v,
                "{key} is in neither"
            );
        }
    }

    #[test]
    fn an_answer_of_another_shape_passes_through() {
        let odd = json!({ "error": "x" });
        assert_eq!(tasks(odd.clone()), odd);
        assert_eq!(runs(odd.clone()), odd);
        assert_eq!(attention(odd.clone()), odd);
        assert_eq!(outcome(json!("x"), &Value::Null), json!("x"));
    }
}
