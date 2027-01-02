//! What the list tools tell an agent. The core answers with the whole of
//! every task and run, for clients that show them; an agent choosing among
//! them pays for each byte in its context. So a list keeps what is acted on
//! (names, status, blockers, holders, declared paths, failing checks, what
//! waits) and leaves the rest to `task_get` and `run_outcome`. Values in,
//! values out; only the MCP's answers change, never the core's.

use serde_json::{Map, Value, json};

/// The characters of description a list's tasks share evenly: a short list
/// has them whole, a long one how each starts.
const BODIES_CHARS: usize = 10_000;
/// Each task's share, however many there are, so that no list is told apart
/// by titles alone.
const ABOUT_LEAST: usize = 40;
/// How long a reason and a text field may be.
const TEXT_CHARS: usize = 300;

/// What a list says of what it left out, in the answer itself: a reader who
/// expects it there is told, whatever its instructions say.
const TASKS_LEFT_OUT: &str = "`revs`, records and dates. A task with `about` in place of \
    `fields.body` shows only how its description starts. task_get has all of one task; \
    `text` searches whole descriptions. A finished task has `writesCount`, how many paths it \
    declared, in place of `writes`.";
const RUNS_LEFT_OUT: &str = "What checks printed, the findings' reasons and fixes, the \
    worktree's path, usage and cost: run_outcome has all of one run.";
const ATTENTION_LEFT_OUT: &str = "The titles of `reviews` with a key (`summary` has \
    them), the rest of a long gate (gate_get), and of what a failed \
    check printed, a long summary or a long line of what a run verified (run_outcome).";

/// The statuses of finished work: what it wrote can no longer collide with
/// anything, so its paths are only counted.
const TASKS_OVER: &[&str] = &["landed", "dropped"];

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
    "completion",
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

/// How many things `list` holds.
fn count(list: &Value) -> Value {
    json!(list.as_array().map_or(0, Vec::len))
}

/// How a task's description starts, past its first headings.
fn about(body: &str, most: usize) -> String {
    let mut rest = body.trim();
    while rest.starts_with('#') {
        rest = rest.split_once('\n').map_or("", |(_, r)| r.trim_start());
    }
    cut(if rest.is_empty() { body.trim() } else { rest }, most)
}

fn task(t: &Value, share: usize) -> Value {
    let mut out = Map::new();
    for key in ["id", "key", "blocks", "subIssues", "pending"] {
        if !is_empty(&t[key]) {
            out.insert(key.into(), t[key].clone());
        }
    }
    let mut fields: Map<String, Value> = t["fields"]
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
    let over = t["fields"]["status"].as_str().unwrap_or_default();
    if TASKS_OVER.contains(&over)
        && let Some(writes) = fields.remove("writes")
    {
        out.insert("writesCount".into(), count(&writes));
    }
    // `body` is always the whole description; what is cut has another name.
    let body = t["fields"]["body"].as_str().unwrap_or_default();
    if body.chars().nth(share).is_some() {
        out.insert("about".into(), Value::from(about(body, share)));
    } else if !body.is_empty() {
        fields.insert("body".into(), Value::from(body));
    }
    out.insert("fields".into(), Value::Object(fields));
    Value::Object(out)
}

/// `task.list`'s answer as `task_list` gives it.
pub fn tasks(mut answer: Value) -> Value {
    let Some(list) = answer["tasks"].as_array() else {
        return answer;
    };
    let share = (BODIES_CHARS / list.len().max(1)).max(ABOUT_LEAST);
    // One board's, said once: a link to any of them needs it.
    let project = list.first().map(|t| t["project"].clone());
    let (count, tasks) = (list.len(), list.iter().map(|t| task(t, share)).collect());
    answer["tasks"] = Value::Array(tasks);
    answer["count"] = json!(count);
    if let Some(project) = project {
        answer["project"] = project;
    }
    answer["leftOut"] = Value::from(TASKS_LEFT_OUT);
    answer
}

/// `task.list`'s answer with only the tasks that have every word of `text`
/// in their key, title or description, and how many were looked through.
pub fn matching(mut answer: Value, text: &str) -> Value {
    let Some(list) = answer.get_mut("tasks").and_then(Value::as_array_mut) else {
        return answer;
    };
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let searched = list.len();
    list.retain(|t| {
        let said = [&t["key"], &t["fields"]["title"], &t["fields"]["body"]]
            .map(|v| v.as_str().unwrap_or_default().to_lowercase())
            .join("\n");
        words.iter().all(|w| said.contains(w.as_str()))
    });
    answer["searched"] = json!(searched);
    answer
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
    answer["leftOut"] = Value::from(RUNS_LEFT_OUT);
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

/// `overseer.files`' answer with each folder said once: the same files, by
/// the folder they are in.
pub fn files(mut answer: Value) -> Value {
    let Some(list) = answer["files"].as_array() else {
        return answer;
    };
    let mut folders = Map::new();
    for path in list.iter().filter_map(Value::as_str) {
        let (folder, name) = path.rsplit_once('/').unwrap_or((".", path));
        let held = folders.entry(folder).or_insert_with(|| json!([]));
        if let Some(held) = held.as_array_mut() {
            held.push(Value::from(name));
        }
    }
    let count = list.len();
    answer["files"] = Value::Object(folders);
    answer["count"] = json!(count);
    answer
}

/// `overseer.attention`'s answer with each run's outcome in brief, and a
/// long gate to how it starts.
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
    let list = |answer: &mut Value, name: &str, each: &dyn Fn(&mut Map<String, Value>)| {
        let held = answer.get_mut(name).and_then(Value::as_array_mut);
        held.into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
            .for_each(each);
    };
    list(&mut answer, "gates", &|gate| {
        if let Some(body) = gate.get_mut("body") {
            *body = short(body);
        }
    });
    // `summary` has a line for each, with its key, title and project.
    list(&mut answer, "reviews", &|review| {
        review.remove("why");
        review.remove("projectName");
        if review.get("key").is_some_and(Value::is_string) {
            review.remove("title");
        }
    });
    answer["count"] = json!(count);
    answer["leftOut"] = Value::from(ATTENTION_LEFT_OUT);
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
            "fields": { "title": "T", "body": "Fix it.", "status": "ready",
                "kind": "milestone", "priority": "none", "assignee": "human:me",
                "blockedBy": ["t-2"], "parent": null, "writes": writes, "sortOrder": 4,
                "added later": "x".repeat(1000) } });
        let got = tasks(json!({ "tasks": [t.clone()] }));
        let (one, f) = (&got["tasks"][0], &got["tasks"][0]["fields"]);
        assert_eq!(one["blocks"], json!(["t-9"]));
        for key in [
            "title",
            "body",
            "status",
            "kind",
            "assignee",
            "blockedBy",
            "writes",
        ] {
            assert_eq!(f[key], t["fields"][key], "{key}");
        }
        for gone in ["priority", "parent", "sortOrder"] {
            assert!(f.get(gone).is_none(), "{gone}");
        }
        let later = f["added later"].as_str().unwrap();
        assert!(later.ends_with('…'), "a field unknown here shows, cut");
    }

    #[test]
    fn a_short_list_has_descriptions_whole_and_every_long_one_how_they_start() {
        let body = format!(
            "## Description\n\n### Why\nUploads é stall. {}",
            "x".repeat(1500)
        );
        let t = json!({ "id": "t-1", "fields": { "title": "T", "body": body } });
        let of = |n: usize| tasks(json!({ "tasks": vec![t.clone(); n] }));
        let few = of(5);
        assert_eq!(few["tasks"][4]["fields"]["body"], body.as_str());
        assert!(few["tasks"][4].get("about").is_none());
        for n in [20, 100, 101, 300, 1000] {
            let got = of(n);
            assert_eq!(got["count"], n);
            assert_eq!(got["tasks"].as_array().unwrap().len(), n);
            let one = &got["tasks"][n - 1];
            assert!(one["fields"].get("body").is_none(), "never a cut `body`");
            let about = one["about"].as_str().unwrap();
            assert!(about.starts_with("Uploads é stall."), "{n}: {about}");
            assert!(about.ends_with('…'), "{n}: {about}");
            let share = (BODIES_CHARS / n).max(ABOUT_LEAST);
            assert!(about.chars().count() <= share + 1, "{n}: {about}");
            assert!(got["leftOut"].as_str().unwrap().contains("task_get"));
        }
        let heading = format!("# {}", "All of it ".repeat(9));
        assert!(about(&heading, 40).starts_with("# All of it"));
        assert_eq!(of(0)["count"], 0);
        assert_eq!(of(0)["tasks"], json!([]));
    }

    #[test]
    fn text_finds_a_task_by_any_part_of_its_description() {
        let deep = format!("{} the Retry queue drops photos", "x ".repeat(3000));
        let list = json!({ "tasks": [
            { "key": "P-1", "fields": { "title": "Uploads stall", "body": deep } },
            { "key": "P-2", "fields": { "title": "Retry the login" } },
        ] });
        let keys = |text: &str| {
            let got = matching(list.clone(), text);
            assert_eq!(got["searched"], 2);
            let found = got["tasks"].as_array().unwrap();
            found.iter().map(|t| t["key"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(keys("retry PHOTOS"), ["P-1"], "every word, in any case");
        assert_eq!(keys("retry"), ["P-1", "P-2"]);
        assert_eq!(keys("stall queue"), ["P-1"], "title and description");
        assert_eq!(keys("p-2"), ["P-2"]);
        assert_eq!(keys("retry payments").len(), 0);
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
        assert!(listed["leftOut"].as_str().unwrap().contains("run_outcome"));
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
    fn finished_work_counts_its_paths_and_unfinished_work_lists_them() {
        let writes = json!(["a.rs", "b.rs", "c.rs"]);
        for (status, over) in [("ready", false), ("landed", true), ("dropped", true)] {
            let t = json!({ "id": "t-1", "fields": { "status": status, "writes": writes } });
            let got = tasks(json!({ "tasks": [t] }));
            let one = &got["tasks"][0];
            assert_eq!(one["fields"]["writes"].is_null(), over, "{status}");
            assert_eq!(one["writesCount"] == 3, over, "{status}");
            assert!(got["leftOut"].as_str().unwrap().contains("writesCount"));
        }
    }

    #[test]
    fn files_are_all_there_under_their_folders() {
        let got = files(json!({ "folder": "/p", "truncated": true,
                                "files": ["README.md", "src/a.rs", "src/ui/b.rs", "src/c.rs"] }));
        assert_eq!(
            got,
            json!({ "folder": "/p", "truncated": true, "count": 4,
                "files": { ".": ["README.md"], "src": ["a.rs", "c.rs"], "src/ui": ["b.rs"] } })
        );
    }

    #[test]
    fn attention_cuts_long_gates_and_says_where_the_rest_is() {
        let got = attention(json!({
            "gates": [{ "id": "m-1", "body": "g".repeat(900) }, { "id": "m-2", "body": "Merge?" }],
            "reviews": [{ "project": "p-1", "projectName": "app", "task": "t-1", "key": "APP-1",
                          "title": "T", "why": "in review" },
                        { "project": "p-1", "task": "t-2", "key": null, "title": "U" }],
            "items": [{ "item": "m-1" }] }));
        assert_eq!(
            got["gates"][0]["body"].as_str().unwrap().chars().count(),
            301
        );
        assert_eq!(got["gates"][1]["body"], "Merge?");
        assert_eq!(
            got["reviews"],
            json!([{ "project": "p-1", "task": "t-1", "key": "APP-1" },
                   { "project": "p-1", "task": "t-2", "key": null, "title": "U" }])
        );
        assert!(got["leftOut"].as_str().unwrap().contains("gate_get"));
    }

    #[test]
    fn an_answer_of_another_shape_passes_through() {
        let odd = json!({ "error": "x" });
        assert_eq!(tasks(odd.clone()), odd);
        assert_eq!(matching(odd.clone(), "x"), odd);
        assert_eq!(runs(odd.clone()), odd);
        assert_eq!(attention(odd.clone()), odd);
        assert_eq!(files(odd.clone()), odd);
        assert_eq!(outcome(json!("x"), &Value::Null), json!("x"));
    }
}
