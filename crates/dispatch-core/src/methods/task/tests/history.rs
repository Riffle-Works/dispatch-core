//! A6: `task.history DEM-1` shows who changed what and when, with time in
//! each status; `audit.list` lists the project's changes by actor and time.

use serde_json::json;

use super::Core;

#[test]
fn history_shows_each_change_and_time_in_status() {
    let core = Core::new();
    let a = core.create("A", json!({}));
    core.call(
        "task.set",
        json!({ "id": a, "status": "ready", "title": "A2" }),
    );
    core.call("task.comment", json!({ "id": "DEM-1", "text": "hi" }));
    let h = core.call("task.history", json!({ "id": "DEM-1" }));
    let what: Vec<String> = h["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                c["what"].as_str().unwrap(),
                c["field"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert_eq!(what, ["created ", "set status", "set title", "record "]);
    assert_eq!(h["changes"][1]["old"], "draft");
    let statuses: Vec<&str> = h["timeInStatus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["draft", "ready"]);
    assert_eq!(h["partial"], false);
}

#[test]
fn audit_lists_changes_newest_first_by_actor() {
    let core = Core::new();
    core.create("A", json!({}));
    core.create("B", json!({}));
    let all = core.call("audit.list", json!({}));
    assert_eq!(all["changes"][0]["new"]["title"], "B");
    let none = core.call("audit.list", json!({ "actor": "human:nobody" }));
    assert_eq!(none["changes"], json!([]));
    let one = core.call("audit.list", json!({ "limit": 1 }));
    assert_eq!(one["changes"].as_array().unwrap().len(), 1);
}
