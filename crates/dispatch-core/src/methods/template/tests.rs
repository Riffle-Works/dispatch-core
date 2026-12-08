//! Lane L through the API, in process: a template makes a task and its
//! sub-tasks (L1); a schedule makes one task per day it falls on (L2).

use std::sync::Arc;

use home::templates::{Date, day};
use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::recur::recur;
use crate::homes::Homes;
use crate::methods::project;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    board: Board,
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
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let board = Board {
            homes,
            links: crate::links::Links::new(&dir.path().join("links")),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
        };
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
            board,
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

    /// The timer's pass as if today were `today`; the tasks made.
    fn recur(&self, today: &str) -> Vec<String> {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        let run = recur(&self.board, &ctx, &project, d(today)).unwrap();
        run.made.into_iter().map(|m| m.task).collect()
    }

    fn titles(&self) -> Vec<String> {
        let list = self.call("task.list", json!({}));
        let mut titles: Vec<String> = list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
            .collect();
        titles.sort();
        titles
    }
}

fn d(raw: &str) -> Date {
    day(raw).unwrap()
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

#[test]
fn a_weekly_schedule_makes_exactly_one_task_a_week() {
    let core = Core::new();
    core.call(
        "template.create",
        json!({
            "name": "Weekly review",
            "id": "tp-weekly",
            "fields": { "title": "Review {date}" },
            "schedule": { "every": "week", "on": "friday" },
        }),
    );
    // 2026-12-11 is a Friday.
    assert_eq!(core.recur("2026-12-11").len(), 1);
    assert_eq!(core.recur("2026-12-11"), Vec::<String>::new());
    assert_eq!(core.recur("2026-12-14"), Vec::<String>::new());
    assert_eq!(core.recur("2026-12-17"), Vec::<String>::new());
    assert_eq!(core.recur("2026-12-18").len(), 1);
    assert_eq!(core.titles(), ["Review 2026-12-11", "Review 2026-12-18"]);
    let entry = core.call("template.get", json!({ "id": "Weekly review" }));
    assert_eq!(entry["lastRun"], "2026-12-18");

    // A schedule taken away stops it.
    core.call(
        "template.set",
        json!({ "id": "tp-weekly", "schedule": null }),
    );
    assert_eq!(core.recur("2026-12-25"), Vec::<String>::new());
    let bad = core
        .try_call(
            "template.set",
            json!({ "id": "tp-weekly", "schedule": { "every": "fortnight" } }),
        )
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidParams);
}
