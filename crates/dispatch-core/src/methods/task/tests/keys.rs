//! A1: every task has a `DIS-n` key, any task method takes the key in
//! place of the id, and `task.branch` names the git branch.

use kernel::rpc::ErrorKind;
use serde_json::json;

use super::{Core, kind};

#[test]
fn tasks_get_sequential_keys_and_a_key_finds_its_task() {
    let core = Core::new();
    let a = core.create("First", json!({}));
    let b = core.create("Second", json!({}));
    assert_eq!(core.get(&a)["key"], "DEM-1");
    assert_eq!(core.get(&b)["key"], "DEM-2");
    assert_eq!(core.get("DEM-2")["id"], b.as_str());
    assert_eq!(core.get("dem-2")["id"], b.as_str());
    let list = core.call("task.list", json!({}));
    assert!(list["tasks"][0]["key"].as_str().is_some());
    assert_eq!(
        kind(&core.error("task.get", json!({ "id": "DEM-9" }))),
        ErrorKind::NotFound
    );
}

#[test]
fn the_key_comes_from_the_config() {
    let core = Core::with_config(Some("key: eng\n"));
    let a = core.create("First", json!({}));
    assert_eq!(core.get(&a)["key"], "ENG-1");
    assert_eq!(core.get("ENG-1")["id"], a.as_str());
}

#[test]
fn methods_take_a_key_for_the_task_and_its_links() {
    let core = Core::new();
    let parent = core.create("Parent", json!({}));
    let child = core.create("Child", json!({}));
    core.call(
        "task.set",
        json!({ "id": "DEM-2", "title": "Renamed", "fields": { "parent": "DEM-1" } }),
    );
    let got = core.get(&child);
    assert_eq!(got["fields"]["title"], "Renamed");
    assert_eq!(got["fields"]["parent"], parent.as_str());
    core.call("task.comment", json!({ "id": "DEM-1", "text": "hi" }));
    assert_eq!(core.get(&parent)["records"][0]["entry"], "hi");
    let e = core.error(
        "task.set",
        json!({ "id": "DEM-1", "fields": { "number": 9 } }),
    );
    assert_eq!(kind(&e), ErrorKind::InvalidParams);
}

#[test]
fn an_id_that_reads_as_a_key_is_refused() {
    let core = Core::new();
    let e = core.error("task.create", json!({ "title": "x", "id": "DEM-1" }));
    assert_eq!(kind(&e), ErrorKind::InvalidParams);
    core.create("y", json!({ "id": "t-1" }));
}

#[test]
fn containers_have_no_key() {
    let core = Core::new();
    let m = core.create("M", json!({ "kind": "milestone" }));
    assert!(core.get(&m).get("key").is_none());
    let t = core.create("T", json!({}));
    assert_eq!(core.get(&t)["key"], "DEM-1");
}

#[test]
fn the_branch_name_follows_the_format() {
    let core = Core::new();
    core.create(
        "Fix the login: tokens!",
        json!({ "assignee": "human:wyat" }),
    );
    let b = core.call("task.branch", json!({ "id": "DEM-1" }));
    assert_eq!(b["branch"], "wyat/dem-1-fix-the-login-tokens");
    assert_eq!(b["key"], "DEM-1");
    let b = core.call("task.branch", json!({ "id": "DEM-1", "person": "ana" }));
    assert_eq!(b["branch"], "ana/dem-1-fix-the-login-tokens");

    let core = Core::with_config(Some("key: ENG\nbranchFormat: \"feature/{key}\"\n"));
    core.create("Anything", json!({}));
    let b = core.call("task.branch", json!({ "id": "ENG-1" }));
    assert_eq!(b["branch"], "feature/eng-1");
}

/// A7: an estimate off the project's scale is refused with the allowed
/// values; a t-shirt size is stored as its points.
#[test]
fn estimates_follow_the_project_scale() {
    let core = Core::with_config(Some("planning:\n  estimates: tShirt\n"));
    let a = core.create("A", json!({ "fields": { "estimate": "L" } }));
    assert_eq!(core.get(&a)["fields"]["estimate"], 5);
    let e = core.error("task.set", json!({ "id": a, "fields": { "estimate": 4 } }));
    assert!(e.message.contains("XS, S, M, L, XL"), "{}", e.message);
}
