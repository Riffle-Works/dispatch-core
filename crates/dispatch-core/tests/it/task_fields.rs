//! Task fields that name other things: links to tasks must name one, and
//! status words resolve to the project's own statuses.

use serde_json::{Value, json};

use crate::common::Session;

fn board() -> (Session, tempfile::TempDir) {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    session.run_json(&[
        "project",
        "add",
        folder.path().to_str().unwrap(),
        "--name",
        "p",
    ]);
    (session, folder)
}

fn call(session: &Session, method: &str, params: &Value) -> Result<Value, String> {
    let out = session.run(&["call", method, &params.to_string()]);
    if out.status.success() {
        Ok(serde_json::from_slice(&out.stdout).unwrap())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn create(session: &Session, extra: &Value) -> Result<Value, String> {
    let mut params = json!({ "project": "p", "title": "t" });
    for (k, v) in extra.as_object().unwrap() {
        params[k] = v.clone();
    }
    call(session, "task.create", &params).map(|v| v["task"].clone())
}

#[test]
fn a_blocker_or_parent_that_names_no_task_is_refused() {
    let (session, _folder) = board();
    let real = create(&session, &json!({})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (extra, says) in [
        (
            json!({ "blockedBy": [""] }),
            "`blockedBy` has an empty task id",
        ),
        (
            json!({ "blockedBy": [real, "t-nope"] }),
            "`blockedBy` names no task: `t-nope`",
        ),
        (json!({ "parent": "" }), "`parent` has an empty task id"),
        (
            json!({ "parent": "e-nope" }),
            "`parent` names no task: `e-nope`",
        ),
    ] {
        let err = create(&session, &extra).unwrap_err();
        assert!(err.contains(says), "{extra}: {err}");
    }
    let ok = create(&session, &json!({ "blockedBy": [real], "parent": real })).unwrap();
    assert_eq!(ok["fields"]["blockedBy"], json!([real]));

    let set = |fields: Value| {
        call(
            &session,
            "task.set",
            &json!({ "project": "p", "id": real, "fields": fields }),
        )
    };
    let err = set(json!({ "blockedBy": [""] })).unwrap_err();
    assert!(err.contains("`blockedBy` has an empty task id"), "{err}");
    let err = set(json!({ "parent": real })).unwrap_err();
    assert!(err.contains("the task itself"), "{err}");
    set(json!({ "parent": null, "blockedBy": [] })).unwrap();
}

#[test]
fn common_status_words_resolve_to_the_projects_statuses() {
    let (session, _folder) = board();
    let task = create(&session, &json!({ "status": "todo" })).unwrap();
    assert_eq!(task["fields"]["status"], "ready");
    let id = task["id"].as_str().unwrap();
    for (word, status) in [
        ("in progress", "working"),
        ("In Review", "review"),
        ("backlog", "draft"),
        ("done", "landed"),
    ] {
        let set = call(
            &session,
            "task.set",
            &json!({ "project": "p", "id": id, "status": word }),
        )
        .unwrap();
        assert_eq!(set["task"]["fields"]["status"], status, "{word}");
    }
    let listed = call(
        &session,
        "task.list",
        &json!({ "project": "p", "status": "done", "all": true }),
    )
    .unwrap();
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 1);

    let err = call(
        &session,
        "task.set",
        &json!({ "project": "p", "id": id, "status": "someday" }),
    )
    .unwrap_err();
    assert!(err.contains("`someday` is not a status here"), "{err}");
    assert!(err.contains("draft, ready, working"), "{err}");
}
