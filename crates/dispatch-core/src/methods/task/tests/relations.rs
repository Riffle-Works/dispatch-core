//! A5: relations read both ways, duplicates close themselves, and every
//! parent reports its sub-issue progress.

use serde_json::json;

use super::Core;

#[test]
fn a_blocker_lists_what_it_blocks_and_related_reads_both_ways() {
    let core = Core::new();
    let a = core.create("A", json!({}));
    let b = core.create("B", json!({ "blockedBy": [a] }));
    assert_eq!(core.get(&a)["blocks"], json!([b]));
    core.call(
        "task.set",
        json!({ "id": a, "fields": { "relatedTo": ["DEM-2"] } }),
    );
    assert_eq!(core.get(&b)["fields"]["relatedTo"], json!([a]));
    let e = core.error(
        "task.set",
        json!({ "id": a, "fields": { "relatedTo": [a] } }),
    );
    assert!(e.message.contains("itself"), "{}", e.message);
}

#[test]
fn a_duplicate_closes_and_hands_over_its_subscribers() {
    let core = Core::new();
    let original = core.create(
        "Original",
        json!({ "fields": { "subscribers": ["human:bo"] } }),
    );
    let dup = core.create(
        "Dup",
        json!({ "fields": { "subscribers": ["human:bo", "human:ana"] } }),
    );
    core.call(
        "task.set",
        json!({ "id": dup, "fields": { "duplicateOf": original } }),
    );
    assert_eq!(core.get(&dup)["fields"]["status"], "dropped");
    assert_eq!(
        core.get(&original)["fields"]["subscribers"],
        json!(["human:bo", "human:ana"]),
        "each once"
    );
}

#[test]
fn a_parent_shows_progress() {
    let core = Core::new();
    let p = core.create("P", json!({}));
    core.create("A", json!({ "parent": p, "status": "landed" }));
    core.create("B", json!({ "parent": p }));
    assert_eq!(core.get(&p)["subIssues"], json!({ "total": 2, "done": 1 }));
    let list = core.call("task.list", json!({}));
    let row = list["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == p.as_str())
        .unwrap();
    assert_eq!(row["subIssues"]["total"], 2);
}

#[test]
fn a_parent_closes_with_its_last_child_when_configured() {
    let core = Core::with_config(Some("autoCloseParent: true\nautoCloseChildren: true\n"));
    let parent = core.create("P", json!({}));
    let a = core.create("A", json!({ "parent": parent }));
    let b = core.create("B", json!({ "parent": parent }));
    core.call("task.set", json!({ "id": a, "status": "landed" }));
    assert_eq!(core.get(&parent)["fields"]["status"], "draft");
    core.call("task.set", json!({ "id": b, "status": "dropped" }));
    assert_eq!(core.get(&parent)["fields"]["status"], "landed");

    let q = core.create("Q", json!({}));
    let c = core.create("C", json!({ "parent": q }));
    core.call("task.set", json!({ "id": q, "status": "dropped" }));
    assert_eq!(core.get(&c)["fields"]["status"], "dropped");
}
