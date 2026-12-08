//! A2: `task.setMany` sets fields on N tasks in one command, and one bad
//! task refuses all.

use kernel::rpc::ErrorKind;
use serde_json::json;

use super::{Core, kind};

#[test]
fn one_bad_task_refuses_the_batch_and_changes_nothing() {
    let core = Core::new();
    let a = core.create("A", json!({}));
    let e = core.error(
        "task.setMany",
        json!({ "ids": [a, "t-nope"], "priority": "high" }),
    );
    assert_eq!(kind(&e), ErrorKind::NotFound);
    assert_eq!(core.get(&a)["fields"]["priority"], "none");
}

#[test]
fn every_task_gets_the_fields_and_keys_work() {
    let core = Core::new();
    let a = core.create("A", json!({}));
    let b = core.create("B", json!({}));
    let out = core.call(
        "task.setMany",
        json!({ "ids": ["DEM-1", b], "priority": "high", "status": "ready" }),
    );
    assert_eq!(out["tasks"].as_array().unwrap().len(), 2);
    for id in [&a, &b] {
        assert_eq!(core.get(id)["fields"]["priority"], "high");
        assert_eq!(core.get(id)["fields"]["status"], "ready");
    }
}
