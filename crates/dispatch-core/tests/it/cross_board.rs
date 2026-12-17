//! Board containers that span repos: a milestone, board project or
//! initiative on one project's board holds tasks from another's.
//!
//! Containers have no key, so another board names one by its id; a plain
//! task is named by its key (`COR-3`), which resolves on the board whose
//! prefix it carries.

use serde_json::{Value, json};

use crate::common::Session;

/// Two boards, `core` and `app`, each in its own folder.
struct Boards {
    session: Session,
    folders: Vec<tempfile::TempDir>,
}

impl Boards {
    fn new(names: &[&str]) -> Boards {
        let session = Session::new();
        let folders = names
            .iter()
            .map(|name| {
                let folder = tempfile::Builder::new().prefix("board-").tempdir().unwrap();
                let path = folder.path().to_str().unwrap().to_owned();
                session.run_json(&["project", "add", &path, "--name", name]);
                folder
            })
            .collect();
        Boards { session, folders }
    }

    fn call(&self, method: &str, params: &Value) -> Value {
        let out = self.session.run(&["call", method, &params.to_string()]);
        assert!(
            out.status.success(),
            "{method}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn refused(&self, method: &str, params: &Value) -> String {
        let out = self.session.run(&["call", method, &params.to_string()]);
        assert!(!out.status.success(), "{method} should have been refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    /// Create a task on `project`'s board; its view.
    fn create(&self, project: &str, title: &str, extra: Value) -> Value {
        let mut params = json!({ "project": project, "title": title });
        if let Value::Object(more) = extra {
            for (k, v) in more {
                params[k] = v;
            }
        }
        self.call("task.create", &params)["task"].clone()
    }

    fn id(&self, project: &str, title: &str, extra: Value) -> String {
        self.create(project, title, extra)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn child_ids(progress: &Value) -> Vec<&str> {
    progress["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect()
}

#[test]
fn a_milestone_on_one_board_holds_a_task_from_another() {
    let b = Boards::new(&["core", "app"]);
    let m = b.id("core", "Ship it", json!({ "kind": "milestone" }));
    let here = b.id("core", "Core half", json!({ "parent": m }));
    let there = b.id("app", "App half", json!({ "fields": { "milestone": m } }));
    let under = b.id("app", "App sub", json!({ "parent": m }));

    let progress = b.call(
        "milestone.progress",
        &json!({ "project": "core", "milestone": m }),
    );
    let kids = child_ids(&progress);
    for id in [&here, &there, &under] {
        assert!(kids.contains(&id.as_str()), "{id} missing from {kids:?}");
    }
    let shown = progress["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == there.as_str())
        .unwrap()
        .clone();
    assert_eq!(shown["title"], "App half");

    // A plain task is named by its key from the other board, and kept by id.
    let core_task = b.create("core", "Core task", json!({}));
    let key = core_task["key"].as_str().unwrap();
    let sub = b.create("app", "Its app part", json!({ "parent": key }));
    assert_eq!(sub["fields"]["parent"], core_task["id"]);
}

#[test]
fn an_initiative_tree_spans_boards() {
    let b = Boards::new(&["core", "app"]);
    let init = b.id("core", "Make it calm", json!({ "kind": "initiative" }));
    let project = b.id(
        "app",
        "Calm app",
        json!({ "kind": "project", "fields": { "initiatives": [init] } }),
    );
    b.id("app", "Quiet the badges", json!({ "parent": project }));

    let tree = b.call("initiative.tree", &json!({ "project": "core", "id": init }));
    let node = &tree["initiatives"][0];
    assert_eq!(node["projects"], json!([project]), "{tree}");
    assert_eq!(node["progress"]["total"], 1, "{tree}");
    let from_app = b.call("initiative.tree", &json!({ "project": "app", "id": init }));
    assert_eq!(from_app["initiatives"][0]["projects"], json!([project]));

    // The initiative is read and set from the other board, on its own.
    let core_id = b.call("project.list", &json!({}))["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "core")
        .unwrap()["id"]
        .clone();
    let set = b.call(
        "container.set",
        &json!({ "project": "app", "id": init, "lead": "human:wyat" }),
    );
    assert_eq!(
        (set["project"].clone(), set["kind"].clone()),
        (core_id, json!("initiative"))
    );
    let shown = b.call("container.get", &json!({ "project": "core", "id": init }));
    assert_eq!(shown["lead"], "human:wyat");
    let err = b.refused(
        "container.set",
        &json!({ "project": "app", "id": "e-nothing", "lead": "human:wyat" }),
    );
    assert!(err.contains("no project or initiative"), "{err}");
}

#[test]
fn a_reference_to_a_missing_task_is_refused() {
    let b = Boards::new(&["core", "app"]);
    for fields in [
        json!({ "milestone": "COR-999" }),
        json!({ "milestone": "e-nothing" }),
        json!({ "initiatives": ["e-nothing"] }),
        json!({ "parent": "COR-999" }),
    ] {
        let err = b.refused(
            "task.create",
            &json!({ "project": "app", "title": "x", "fields": fields }),
        );
        assert!(err.contains("names no task"), "{fields}: {err}");
    }
}

#[test]
fn a_moved_task_reads_as_missing_not_rebound() {
    let b = Boards::new(&["core", "app", "site"]);
    let m = b.id("core", "Ship it", json!({ "kind": "milestone" }));
    let child = b.id("app", "App half", json!({ "fields": { "milestone": m } }));

    let moved = b.call(
        "task.move",
        &json!({ "project": "core", "id": m, "to": "site" }),
    );
    let new_id = moved["task"]["id"].as_str().unwrap().to_owned();
    assert_ne!(new_id, m);

    let err = b.refused(
        "milestone.progress",
        &json!({ "project": "core", "milestone": m }),
    );
    assert!(err.contains("no task"), "{err}");
    let there = b.call(
        "milestone.progress",
        &json!({ "project": "site", "milestone": new_id }),
    );
    assert!(
        !child_ids(&there).contains(&child.as_str()),
        "the child was rebound to the moved milestone: {there}"
    );
    let err = b.refused(
        "task.set",
        &json!({ "project": "app", "id": child, "fields": { "milestone": m } }),
    );
    assert!(err.contains("names no task"), "{err}");
}

#[test]
fn a_session_sees_no_children_from_a_board_it_cannot_reach() {
    let b = Boards::new(&["core", "app"]);
    let m = b.id("core", "Ship it", json!({ "kind": "milestone" }));
    let here = b.id("core", "Core half", json!({ "parent": m }));
    let there = b.id("app", "App half", json!({ "fields": { "milestone": m } }));
    // A session working in core's folder reaches core's board only.
    let (_terminal, token) = b.session.token_terminal_in(Some(b.folders[0].path()));
    let as_session = |method: &str, params: &Value| -> Value {
        let out = b
            .session
            .run_as(&token, &["call", method, &params.to_string()]);
        assert!(
            out.status.success(),
            "{method}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let params = json!({ "project": "core", "milestone": m });
    let progress = as_session("milestone.progress", &params);
    assert_eq!(child_ids(&progress), vec![here.as_str()], "{progress}");
    let listed = as_session("task.children", &json!({ "project": "core", "id": m }));
    let ids: Vec<&str> = listed["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![here.as_str()]);
    // The operator reaches both.
    let all = b.call("milestone.progress", &params);
    assert!(child_ids(&all).contains(&there.as_str()), "{all}");
}

#[test]
fn an_id_that_reads_like_a_key_still_resolves_across_boards() {
    // `e-` and eight hex digits that are all decimal reads as the key `E-…`.
    let b = Boards::new(&["core", "app"]);
    let init = b.id(
        "core",
        "Make it calm",
        json!({ "kind": "initiative", "id": "e-12345678" }),
    );
    assert_eq!(init, "e-12345678");
    let project = b.id(
        "app",
        "Calm app",
        json!({ "kind": "project", "fields": { "initiatives": [init] } }),
    );
    let tree = b.call("initiative.tree", &json!({ "project": "core", "id": init }));
    assert_eq!(
        tree["initiatives"][0]["projects"],
        json!([project]),
        "{tree}"
    );
}
