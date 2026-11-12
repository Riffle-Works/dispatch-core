//! The daily allocation, in process: the timer's job applies a project's
//! allocation once a day, and only where the config asks for it.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use serde_json::{Value, json};

use super::run_daily;
use crate::homes::Homes;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    board: Board,
    _dir: tempfile::TempDir,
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
        Core {
            kernel,
            board,
            _dir: dir,
        }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// A project named `name` with `config` and a lead, a valid milestone
    /// and one unassigned task.
    fn project(&self, name: &str, config: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(".dispatch")).unwrap();
        std::fs::write(folder.path().join(".dispatch/config.yml"), config).unwrap();
        self.call(
            "project.add",
            json!({ "path": folder.path(), "name": name }),
        );
        let create = |id: &str, fields: Value| {
            self.call(
                "task.create",
                json!({ "project": name, "title": id, "id": id, "fields": fields }),
            );
        };
        create(
            "p",
            json!({ "kind": "project", "status": "working", "assignee": "human:lead" }),
        );
        let due = planning::dates::add(&planning::dates::today(kernel::now_ms()), 30).unwrap();
        create(
            "m",
            json!({ "kind": "milestone", "parent": "p", "dueDate": due,
                    "body": "Done means: done" }),
        );
        create("t", json!({ "parent": "m" }));
        folder
    }

    fn runs(&self, project: &str) -> Vec<Value> {
        self.call("planning.runs", json!({ "project": project }))["runs"]
            .as_array()
            .unwrap()
            .clone()
    }
}

#[test]
fn the_daily_allocation_runs_once_a_day_where_the_config_asks() {
    let core = Core::new();
    let _daily = core.project("daily", "planning:\n  allocation: daily\n");
    let _manual = core.project("manual", "planning:\n  allocation: manual\n");

    run_daily(&core.kernel, &core.board);
    let runs = core.runs("daily");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["trigger"], "daily");
    assert_eq!(runs[0]["assigned"], 1);
    let t = core.call("task.get", json!({ "project": "daily", "id": "t" }));
    assert_eq!(t["fields"]["assignee"], "human:lead");
    assert!(core.runs("manual").is_empty(), "manual is left alone");

    // The next tick the same day does nothing.
    run_daily(&core.kernel, &core.board);
    assert_eq!(core.runs("daily").len(), 1);
}
