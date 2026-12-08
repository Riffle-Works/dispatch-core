//! A3: a removed task can be restored as it was; `--purge` removes for good.

use kernel::rpc::ErrorKind;
use serde_json::json;

use super::{Core, kind};

#[test]
fn a_removed_task_waits_in_the_trash_and_comes_back_unchanged() {
    let core = Core::new();
    let a = core.create("A", json!({ "priority": "high" }));
    core.call("task.comment", json!({ "id": a, "text": "note" }));
    let before = core.get(&a);
    core.call("task.remove", json!({ "id": "DEM-1" }));
    assert_eq!(
        kind(&core.error("task.get", json!({ "id": a }))),
        ErrorKind::NotFound
    );
    let trash = core.call("task.trash", json!({}));
    assert_eq!(trash["tasks"][0]["id"], a.as_str());
    let back = core.call("task.restore", json!({ "id": "DEM-1" }));
    assert_eq!(back["fields"], before["fields"]);
    assert_eq!(core.get(&a)["records"], before["records"]);
    assert_eq!(core.call("task.trash", json!({}))["tasks"], json!([]));
}

#[test]
fn purge_removes_for_good() {
    let core = Core::new();
    let a = core.create("A", json!({}));
    core.call("task.remove", json!({ "id": a, "purge": true }));
    let e = core.error("task.restore", json!({ "id": a }));
    assert_eq!(kind(&e), ErrorKind::NotFound);
}

#[test]
fn tidy_with_nothing_due_changes_nothing() {
    let core = Core::with_config(Some("autoArchiveDays: 7\nautoCloseStaleDays: 30\n"));
    core.create("A", json!({}));
    let out = core.call("task.tidy", json!({}));
    assert_eq!(out, json!({ "purged": 0, "archived": 0, "closed": 0 }));
}
