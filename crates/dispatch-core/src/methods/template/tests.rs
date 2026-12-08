//! Lane L through the API, in process: a template makes a task and its
//! sub-tasks (L1).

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
    _folder: tempfile::TempDir,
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
        kernel
            .call(
                Caller::new(Transport::InProcess),
                "project.add",
                json!({ "path": folder.path(), "name": "demo" }),
            )
            .unwrap();
        Core {
            kernel,
            _dir: dir,
            _folder: folder,
        }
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

    fn task(&self, id: &str) -> Value {
        self.call("task.get", json!({ "id": id }))["fields"].clone()
    }
}

#[test]
fn a_template_makes_its_task_and_sub_tasks() {
    let core = Core::new();
    core.call(
        "template.create",
        json!({
            "name": "Bug report",
            "default": true,
            "fields": { "title": "Bug: ", "labels": ["bug"], "priority": "high", "estimate": 2 },
            "children": [{ "title": "Reproduce" }, { "title": "Write a test" }],
        }),
    );
    let used = core.call(
        "template.use",
        json!({ "title": "Bug: login fails", "fields": { "priority": "urgent" } }),
    );
    let task = used["task"].as_str().unwrap();
    let fields = core.task(task);
    assert_eq!(fields["title"], "Bug: login fails");
    assert_eq!(fields["labels"], json!(["bug"]));
    assert_eq!(fields["priority"], "urgent");
    assert_eq!(fields["estimate"], 2);
    let children = used["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    let first = core.task(children[0].as_str().unwrap());
    assert_eq!(first["title"], "Reproduce");
    assert_eq!(first["parent"], task);

    // One default, unique names, a title required.
    let second = core
        .try_call(
            "template.create",
            json!({ "name": "Chore", "default": true, "fields": { "title": "x" } }),
        )
        .unwrap_err();
    assert_eq!(second.kind, ErrorKind::Conflict);
    let same = core
        .try_call(
            "template.create",
            json!({ "name": "bug REPORT", "fields": { "title": "x" } }),
        )
        .unwrap_err();
    assert_eq!(same.kind, ErrorKind::Conflict);
    let untitled = core
        .try_call("template.create", json!({ "name": "Empty", "fields": {} }))
        .unwrap_err();
    assert_eq!(untitled.kind, ErrorKind::InvalidParams);
    let none = core
        .try_call("template.use", json!({ "template": "nope" }))
        .unwrap_err();
    assert_eq!(none.kind, ErrorKind::NotFound);
}
