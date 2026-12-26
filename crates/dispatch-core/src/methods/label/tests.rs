//! Lane D through the API, in process: labels and groups (D1), and the
//! project's statuses (D2).

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

struct Core {
    kernel: Kernel,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
}

impl Core {
    fn new() -> Core {
        let dir = tempfile::tempdir().unwrap();
        let homes = Arc::new(Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes),
            EventConfig::default(),
        )
        .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let core = Core {
            kernel,
            _dir: dir,
            folder,
        };
        core.kernel
            .call(
                Caller::new(Transport::InProcess),
                "project.add",
                json!({ "path": core.folder.path(), "name": "demo" }),
            )
            .unwrap();
        core
    }

    fn try_call(&self, method: &str, mut params: Value) -> Result<Value, RpcError> {
        params["project"] = json!("demo");
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn task(&self, id: &str, labels: &[&str]) {
        self.call(
            "task.create",
            json!({ "title": id, "id": id, "labels": labels }),
        );
    }

    fn labels_of(&self, id: &str) -> Value {
        self.call("task.get", json!({ "id": id }))["fields"]["labels"].clone()
    }
}

#[test]
fn a_single_select_group_keeps_one_of_its_labels() {
    let core = Core::new();
    let group = core.call(
        "label.create",
        json!({ "name": "Size", "group": true, "exclusive": true }),
    );
    assert_eq!(group["exclusive"], true);
    for name in ["S", "M", "L"] {
        core.call("label.create", json!({ "name": name, "parent": "Size" }));
    }
    core.call("label.create", json!({ "name": "bug" }));
    core.task("t-1", &["bug", "S"]);

    core.call("label.apply", json!({ "task": "t-1", "add": ["m"] }));
    assert_eq!(core.labels_of("t-1"), json!(["bug", "M"]));

    // A label outside the group leaves the group's choice alone.
    core.call(
        "label.apply",
        json!({ "task": "t-1", "add": ["ux"], "remove": ["BUG"] }),
    );
    assert_eq!(core.labels_of("t-1"), json!(["M", "ux"]));

    let list = core.call("label.list", json!({}));
    let names: Vec<&str> = list["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"Size") && names.contains(&"M"), "{list}");
    let m = list["labels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "M")
        .unwrap();
    assert_eq!(m["uses"], 1);
    assert_eq!(list["unregistered"], json!([{ "name": "ux", "uses": 1 }]));

    // A group with labels in it cannot go; a duplicate sibling is refused.
    let dup = core
        .try_call("label.create", json!({ "name": "s", "parent": "Size" }))
        .unwrap_err();
    assert_eq!(dup.kind, ErrorKind::Conflict);
    let into_label = core
        .try_call("label.create", json!({ "name": "XL", "parent": "bug" }))
        .unwrap_err();
    assert_eq!(into_label.kind, ErrorKind::InvalidParams);
}

#[test]
fn merging_and_renaming_relabel_every_task() {
    let core = Core::new();
    core.call("label.create", json!({ "name": "bug" }));
    core.call(
        "label.create",
        json!({ "name": "defect", "color": "#e5484d" }),
    );
    core.task("t-1", &["DEFECT", "ux"]);
    core.task("t-2", &["Bug", "defect"]);
    core.task("t-3", &["ux"]);

    let merged = core.call("label.merge", json!({ "from": "defect", "into": "bug" }));
    assert_eq!(merged["into"], "bug");
    let mut relabeled: Vec<&str> = merged["relabeled"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    relabeled.sort_unstable();
    assert_eq!(relabeled, ["t-1", "t-2"]);
    assert_eq!(core.labels_of("t-1"), json!(["bug", "ux"]));
    assert_eq!(core.labels_of("t-2"), json!(["Bug"]), "once, any case");
    let list = core.call("label.list", json!({}));
    assert_eq!(list["labels"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["labels"][0]["uses"], 2);

    core.call("label.set", json!({ "id": "bug", "name": "Bug" }));
    assert_eq!(core.labels_of("t-1"), json!(["Bug", "ux"]));
    assert_eq!(core.labels_of("t-3"), json!(["ux"]));

    core.call("label.archive", json!({ "id": "Bug" }));
    let shown = core.call("label.list", json!({}));
    assert_eq!(shown["labels"], json!([]));
    let all = core.call("label.list", json!({ "archived": true }));
    assert_eq!(all["labels"][0]["archived"], true);
}

#[test]
fn statuses_are_read_set_in_order_and_kept_while_tasks_use_them() {
    let core = Core::new();
    let config = core.folder.path().join(".dispatch").join("config.yml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        "# kept\nstatuses:\n  - ready\n  - working\n  - landed\nplanning:\n  capacity: 2\n",
    )
    .unwrap();
    let before = core.call("project.statuses.get", json!({}));
    assert_eq!(before["statuses"][1]["name"], "working");
    assert_eq!(before["statuses"][1]["type"], "started");
    assert_eq!(before["statuses"][1]["position"], 1);

    core.call(
        "task.create",
        json!({ "title": "t", "id": "t-1", "status": "working" }),
    );
    let removing = core
        .try_call(
            "project.statuses.set",
            json!({ "statuses": [
                { "name": "ready", "type": "unstarted" },
                { "name": "landed", "type": "completed" },
            ] }),
        )
        .unwrap_err();
    assert_eq!(removing.kind, ErrorKind::InvalidParams);
    assert!(removing.message.contains("t-1"), "{}", removing.message);

    let after = core.call(
        "project.statuses.set",
        json!({ "statuses": [
            { "name": "landed", "type": "completed", "position": 3 },
            { "name": "ready", "type": "unstarted", "color": "#999999", "position": 0 },
            { "name": "review", "type": "started", "position": 2 },
            { "name": "working", "type": "started", "position": 1 },
        ] }),
    );
    let names: Vec<&str> = after["statuses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["ready", "working", "review", "landed"]);
    assert_eq!(after["statuses"][0]["color"], "#999999");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.starts_with("# kept\n"), "{text}");
    assert!(text.ends_with("planning:\n  capacity: 2\n"), "{text}");

    let dup = core
        .try_call(
            "project.statuses.set",
            json!({ "statuses": [
                { "name": "working", "type": "started" },
                { "name": "Working", "type": "started" },
            ] }),
        )
        .unwrap_err();
    assert_eq!(dup.kind, ErrorKind::InvalidParams);
}
