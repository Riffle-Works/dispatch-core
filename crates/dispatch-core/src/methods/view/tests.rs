//! Saved views through the API, in process: a view's query answers what
//! the query run directly answers; a team view is in the project's line
//! for every teammate, and a personal one never is.

use kernel::rpc::ErrorKind;
use serde_json::{Value, json};

use crate::methods::query::tests::Core;

fn seeded() -> Core {
    let core = Core::new();
    core.task(
        "demo",
        "t-a",
        &json!({ "priority": "urgent", "labels": ["bug"] }),
    );
    core.task(
        "demo",
        "t-b",
        &json!({ "priority": "low", "labels": ["bug"] }),
    );
    core.task("demo", "t-c", &json!({ "priority": "high" }));
    core
}

fn ids(answer: &Value) -> Vec<String> {
    answer["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_saved_views_query_returns_the_same_rows_as_the_query_run_directly() {
    let core = seeded();
    let query = json!({ "q": "label:bug", "sort": [{ "field": "priority" }], "group": "priority" });
    let direct = core.call(
        "task.query",
        json!({ "project": "demo", "q": "label:bug", "sort": [{ "field": "priority" }],
                "group": "priority" }),
    );
    for scope in ["personal", "team"] {
        let view = core.call(
            "view.create",
            json!({ "project": "demo", "name": format!("Bugs ({scope})"), "scope": scope,
                    "query": query }),
        );
        let ran = core.call("view.run", json!({ "id": view["id"] }));
        assert_eq!(ids(&ran), ids(&direct), "{scope}");
        assert_eq!(ran["groups"], direct["groups"], "{scope}");
        assert_eq!(ids(&ran), ["t-a", "t-b"]);
    }
}

#[test]
fn a_team_view_is_in_the_line_and_a_personal_one_never_is() {
    let core = seeded();
    let team = core.call(
        "view.create",
        json!({ "project": "demo", "name": "Urgent", "scope": "team", "q": "priority:urgent" }),
    );
    let mine = core.call(
        "view.create",
        json!({ "project": "demo", "name": "Mine", "q": "assignee:me" }),
    );
    assert_eq!(mine["scope"], "personal");
    // What a teammate's core reads: the project's line.
    let line = core.call(
        "collection.list",
        json!({ "project": "demo", "kind": "view" }),
    );
    let in_line: Vec<&str> = line["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(in_line, [team["id"].as_str().unwrap()]);
    assert!(
        team["value"]["owner"]
            .as_str()
            .unwrap()
            .starts_with("human:")
    );
    // This person sees both.
    let listed = core.call("view.list", json!({ "project": "demo" }));
    let names: Vec<&str> = listed["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Mine", "Urgent"]);
}

#[test]
fn views_change_and_go_and_a_bad_query_is_refused() {
    let core = seeded();
    for scope in ["personal", "team"] {
        let v = core.call(
            "view.create",
            json!({ "project": "demo", "name": "V", "scope": scope, "q": "priority:low" }),
        );
        let id = v["id"].clone();
        core.call(
            "view.set",
            json!({ "id": id, "q": "priority:high", "name": "High" }),
        );
        let got = core.call("view.get", json!({ "id": id }));
        assert_eq!(got["name"], "High");
        assert_eq!(ids(&core.call("view.run", json!({ "id": id }))), ["t-c"]);
        let err = core
            .try_call("view.set", json!({ "id": id, "q": "colour:red" }))
            .unwrap_err();
        assert_eq!(
            err.kind,
            ErrorKind::InvalidParams,
            "{scope}: {}",
            err.message
        );
        core.call("view.remove", json!({ "id": id }));
        let gone = core.try_call("view.get", json!({ "id": id })).unwrap_err();
        assert_eq!(gone.kind, ErrorKind::NotFound, "{scope}");
    }
    let err = core
        .try_call(
            "view.create",
            json!({ "name": "No project", "scope": "team", "q": "is:open" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
}

#[test]
fn records_from_another_machine_keep_the_later_change() {
    let core = seeded();
    let v = core.call(
        "view.create",
        json!({ "project": "demo", "name": "Here", "q": "is:open" }),
    );
    let id = v["id"].as_str().unwrap();
    let at = v["updatedMs"].as_i64().unwrap();
    let theirs = |name: &str, ms: i64, removed: bool| {
        json!({ "records": [{ "kind": "view", "id": id, "updatedMs": ms, "removed": removed,
                               "value": { "name": name, "query": { "q": "is:open" } } }] })
    };
    let older = core.call("personal.merge", theirs("Older", at - 1, false));
    assert_eq!(older["applied"], 0);
    assert_eq!(core.call("view.get", json!({ "id": id }))["name"], "Here");
    let newer = core.call("personal.merge", theirs("There", at + 1, false));
    assert_eq!(newer["applied"], 1);
    assert_eq!(core.call("view.get", json!({ "id": id }))["name"], "There");
    core.call("personal.merge", theirs("There", at + 2, true));
    assert!(core.try_call("view.get", json!({ "id": id })).is_err());
    let all = core.call("personal.records", json!({}));
    assert_eq!(all["records"][0]["removed"], true);
    // Nothing else of this machine's goes in.
    let wrong = core.try_call(
        "personal.merge",
        json!({ "records": [{ "kind": "secret", "id": "x", "updatedMs": 1, "value": {} }] }),
    );
    assert!(wrong.is_err());
}
