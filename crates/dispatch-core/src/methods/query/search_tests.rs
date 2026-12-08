//! `task.search` and `search` through the API, in process: a key typed
//! exactly is first, and one search ranks tasks, docs, projects and people
//! together.

use serde_json::{Value, json};

use super::tests::Core;
use crate::methods::{collection, project};

fn kinds_and_ids(answer: &Value) -> Vec<(String, String)> {
    answer["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["kind"].as_str().unwrap().to_owned(),
                h["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn seeded() -> Core {
    let mut core = Core::new();
    core.project("billing");
    core.task(
        "demo",
        "t-a",
        &json!({ "title": "Fix login", "number": 12 }),
    );
    core.task(
        "demo",
        "t-b",
        &json!({ "title": "Write docs", "body": "about login" }),
    );
    core.task("billing", "t-c", &json!({ "title": "Invoice totals" }));
    core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Login design",
                "body": "## Flow\n\nHow login works." }),
    );
    let demo = core
        .kernel
        .read(|conn| project::resolve(conn, "demo"))
        .unwrap();
    collection::write(
        &core.board,
        &core.ctx(),
        &demo,
        "person",
        "ana",
        json!({ "op": "put", "value": { "handle": "ana", "name": "Ana Login", "email": "ana@example.com" } }),
    )
    .unwrap();
    core
}

#[test]
fn task_search_puts_a_key_typed_exactly_first() {
    let core = seeded();
    let hits = core.call(
        "task.search",
        json!({ "project": "demo", "query": "DIS-12" }),
    );
    assert_eq!(hits["hits"][0]["task"]["id"], "t-a");
    assert_eq!(hits["hits"][0]["matched"], "key");
    let words = core.call(
        "task.search",
        json!({ "project": "demo", "query": "login" }),
    );
    let ids: Vec<&str> = words["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["task"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["t-a", "t-b"]);
    let elsewhere = core.call("task.search", json!({ "query": "invoice" }));
    assert_eq!(elsewhere["hits"][0]["task"]["id"], "t-c");
}

#[test]
fn search_ranks_tasks_docs_projects_and_people_together() {
    let core = seeded();
    let found = kinds_and_ids(&core.call("search", json!({ "query": "login" })));
    let kinds: Vec<&str> = found.iter().map(|(k, _)| k.as_str()).collect();
    assert!(kinds.contains(&"task"), "{found:?}");
    assert!(kinds.contains(&"doc"), "{found:?}");
    assert!(kinds.contains(&"person"), "{found:?}");
    // A title word outranks a body word: the body-only task is last.
    assert_eq!(
        found.last().unwrap(),
        &("task".to_owned(), "t-b".to_owned())
    );
    let projects = kinds_and_ids(&core.call("search", json!({ "query": "billing" })));
    assert_eq!(projects[0].0, "project");
    let only = kinds_and_ids(&core.call("search", json!({ "query": "login", "kinds": ["doc"] })));
    assert!(only.iter().all(|(k, _)| k == "doc") && !only.is_empty());
    let key = kinds_and_ids(&core.call("search", json!({ "query": "#12" })));
    assert_eq!(key[0], ("task".to_owned(), "t-a".to_owned()));
}
