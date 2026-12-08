//! Lane H through the API, in process: the timer makes and closes cycles
//! and rolls unfinished tasks forward (H1); `cycle.stats` replays the log
//! (H2).

use std::sync::Arc;

use home::cycles::{Date, Duration};
use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::daily::advance;
use crate::homes::Homes;
use crate::methods::project;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    board: Board,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
}

impl Core {
    fn new(cycles: &str) -> Core {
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
        let config = folder.path().join(".dispatch");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.yml"), cycles).unwrap();
        let core = Core {
            kernel,
            board,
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

    /// The timer's pass as if today were `today`.
    fn advance(&self, today: Date) -> super::daily::Advanced {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        advance(&self.board, &ctx, &project, today).unwrap()
    }

    fn cycle_of(&self, task: &str) -> Value {
        self.call("task.get", json!({ "id": task }))["fields"]["cycle"].clone()
    }
}

fn today() -> Date {
    home::cycles::today(kernel::now_ms())
}

const TWO_WEEKS: &str = "cycles:\n  length: 2\n  startDay: monday\n  upcoming: 2\n";

#[test]
fn the_timer_makes_the_current_and_upcoming_cycles_once() {
    let core = Core::new(TWO_WEEKS);
    let made = core.advance(today());
    assert_eq!(made.created, [1, 2, 3]);
    assert_eq!(core.advance(today()).created, [0_u64; 0]);

    let current = core.call("cycle.current", json!({}));
    assert_eq!(current["number"], 1);
    assert_eq!(current["state"], "current");
    let start = home::cycles::day(current["start"].as_str().unwrap()).unwrap();
    assert_eq!(start.weekday(), home::cycles::Weekday::Monday);
    assert_eq!(
        current["end"],
        home::cycles::iso(start + Duration::days(13)).as_str()
    );
    let next = core.call("cycle.get", json!({ "cycle": "next" }));
    assert_eq!(next["number"], 2);
    let list = core.call("cycle.list", json!({}));
    assert_eq!(list["cycles"].as_array().unwrap().len(), 3);

    // No `cycles:` block: the timer leaves the project alone.
    let off = Core::new("planning:\n  capacity: 2\n");
    assert_eq!(off.advance(today()).created, [0_u64; 0]);
    assert!(off.call("cycle.current", json!({})).is_null());
}

#[test]
fn a_closed_cycle_rolls_its_unfinished_tasks_into_the_next() {
    let core = Core::new(TWO_WEEKS);
    let then = today() - Duration::days(21);
    assert_eq!(core.advance(then).created, [1, 2, 3]);
    for (id, status) in [("t-1", "working"), ("t-2", "landed"), ("t-3", "dropped")] {
        core.call(
            "task.create",
            json!({ "title": id, "id": id, "status": status }),
        );
        core.call("task.set", json!({ "id": id, "fields": { "cycle": 1 } }));
    }
    let moved = core.advance(today());
    assert_eq!(moved.closed, [1]);
    assert_eq!(moved.rolled_over, ["t-1"]);
    assert_eq!(core.cycle_of("t-1"), 2);
    assert_eq!(core.cycle_of("t-2"), 1);

    let closed = core.call("cycle.get", json!({ "cycle": 1 }));
    assert_eq!(closed["closed"], true);
    assert_eq!(closed["rolledOver"], 1);
    assert_eq!(core.advance(today()).closed, [0_u64; 0]);
}

#[test]
fn assign_takes_a_number_or_current_and_stats_replay_the_day() {
    let core = Core::new(TWO_WEEKS);
    core.advance(today());
    for id in ["t-1", "t-2", "t-3"] {
        core.call("task.create", json!({ "title": id, "id": id }));
    }
    core.call("cycle.assign", json!({ "task": "t-1", "cycle": "current" }));
    core.call("cycle.assign", json!({ "task": "t-2", "cycle": 1 }));
    core.call("cycle.assign", json!({ "task": "t-3", "cycle": "next" }));
    assert_eq!(core.cycle_of("t-1"), 1);
    assert_eq!(core.cycle_of("t-3"), 2);
    core.call(
        "task.set",
        json!({ "id": "t-2", "fields": { "status": "landed", "estimate": 3 } }),
    );
    let missing = core
        .try_call("cycle.assign", json!({ "task": "t-1", "cycle": 99 }))
        .unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound);

    let stats = core.call("cycle.stats", json!({ "cycle": "current" }));
    let last = stats["days"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["date"], home::cycles::iso(today()).as_str());
    assert_eq!(last["scope"], 2);
    assert_eq!(last["completed"], 1);
    assert_eq!(last["completedPoints"], 3.0);
    assert_eq!(stats["cycle"]["completed"], 1);

    core.call("cycle.assign", json!({ "task": "t-1" }));
    assert!(core.cycle_of("t-1").is_null());
    core.call("cycle.set", json!({ "cycle": 1, "name": "Polish" }));
    assert_eq!(core.call("cycle.current", json!({}))["name"], "Polish");
}
