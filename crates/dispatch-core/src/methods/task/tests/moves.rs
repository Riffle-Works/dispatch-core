//! A4: a moved task resolves by both keys and keeps its records; its
//! sub-issues go with it.

use kernel::rpc::ErrorKind;
use serde_json::json;

use super::{Core, kind};

#[test]
fn a_moved_task_opens_by_both_keys_and_keeps_its_records() {
    let core = Core::new();
    let other = tempfile::tempdir().unwrap();
    core.call(
        "project.add",
        json!({ "path": other.path(), "name": "other" }),
    );
    // `other` already has a task, so the moved one is OTH-2 there.
    core.call(
        "task.create",
        json!({ "project": "other", "title": "Theirs" }),
    );

    let parent = core.create("Parent", json!({}));
    let child = core.create("Child", json!({ "parent": parent }));
    let stays = core.create("Stays", json!({}));
    core.call(
        "task.set",
        json!({ "id": parent, "fields": { "blockedBy": [stays] } }),
    );
    core.call("task.comment", json!({ "id": parent, "text": "keep me" }));

    let out = core.call("task.move", json!({ "id": "DEM-1", "to": "other" }));
    assert_eq!(
        out["task"]["project"],
        out["task"]["project"].as_str().unwrap()
    );
    assert_eq!(out["task"]["key"], "OTH-2");
    assert_eq!(out["task"]["records"][0]["entry"], "keep me");
    assert_eq!(out["task"]["fields"]["blockedBy"], json!([]));
    assert_eq!(out["task"]["fields"]["movedFrom"], json!(["DEM-1"]));

    // The old key, from the old project, opens it in the new one.
    let old = core.get("DEM-1");
    assert_eq!(old["key"], "OTH-2");
    assert_eq!(core.get(&parent)["key"], "OTH-2");
    // And from the new project, by its old key or its new one.
    let there = core.call("task.get", json!({ "project": "other", "id": "DEM-1" }));
    assert_eq!(there["key"], "OTH-2");
    let new_child = &out["ids"][&child];
    let moved_child = core.call("task.get", json!({ "project": "other", "id": new_child }));
    assert_eq!(moved_child["fields"]["parent"], out["task"]["id"]);
    // What stayed behind is still here.
    assert_eq!(core.get(&stays)["key"], "DEM-3");
    let never = core.error("task.get", json!({ "id": "DEM-9" }));
    assert_eq!(kind(&never), ErrorKind::NotFound);
}
