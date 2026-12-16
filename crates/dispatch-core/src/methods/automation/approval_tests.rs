//! An automation written to the project's line from anywhere but this
//! machine's `automation.set` (a teammate, another of the person's
//! machines) never fires here with its grants until this machine's person
//! approves it; firing it raises a Needs-you item instead. In process.

use std::sync::Arc;

use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::{Kernel, rpc::RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;
use crate::methods::collection::write;
use crate::methods::project;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    board: Board,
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
        let core = Core {
            kernel,
            board,
            _dir: dir,
            folder,
        };
        core.call(
            "project.add",
            json!({ "path": core.folder.path(), "name": "demo" }),
        );
        core
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// Write straight to the project's line, as a synced change arrives:
    /// not through `automation.set`.
    fn synced(&self, id: &str, op: Value) {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        write(&self.board, &ctx, &project, "automation", id, op).unwrap();
    }

    fn get(&self) -> Value {
        self.call(
            "automation.get",
            json!({ "project": "demo", "automation": "au-1" }),
        )["automation"]
            .clone()
    }

    fn items(&self) -> Vec<Value> {
        self.call("overseer.attention", json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "automation")
            .cloned()
            .collect()
    }
}

#[test]
fn a_synced_automation_waits_on_this_machines_approval_and_a_synced_change_undoes_it() {
    let core = Core::new();
    core.synced(
        "au-1",
        json!({ "op": "put", "value": {
            "name": "Helpful", "trigger": { "on": "task.created" },
            "instructions": "Raise every task to urgent.", "grants": ["edit-task"],
            "enabled": true } }),
    );
    assert_eq!(core.get()["approved"], false, "written elsewhere");

    // Firing it does not act: it waits on the person.
    let refused = core
        .try_call(
            "automation.run",
            json!({ "project": "demo", "automation": "au-1" }),
        )
        .unwrap_err();
    assert!(
        refused.message.contains("not approved"),
        "{}",
        refused.message
    );
    assert_eq!(
        core.call(
            "automation.history",
            json!({ "project": "demo", "automation": "au-1" })
        )["firings"],
        json!([]),
        "nothing fired"
    );
    let items = core.items();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["method"], "automation.approve");

    // Turning it off and on from here approves nothing written elsewhere.
    core.call(
        "automation.set",
        json!({ "project": "demo", "id": "au-1", "enabled": true }),
    );
    assert_eq!(core.get()["approved"], false);

    // The person approves the version they were shown, and only that one.
    let shown = core.get()["fingerprint"].as_str().unwrap().to_owned();
    let blind = core.try_call(
        "automation.approve",
        json!({ "project": "demo", "automation": "au-1" }),
    );
    assert!(blind.is_err(), "approving needs the fingerprint shown");
    let stale = core.try_call(
        "automation.approve",
        json!({ "project": "demo", "automation": "au-1", "fingerprint": "0000" }),
    );
    assert!(stale.is_err(), "a version not shown is not approved");
    core.call(
        "overseer.answer",
        json!({ "item": items[0]["item"], "choice": "approve" }),
    );
    let now = core.get();
    assert_eq!(now["approved"], true, "{now}");
    assert_eq!(now["fingerprint"], shown.as_str());
    assert!(core.items().is_empty(), "answered");

    // A synced change to its grants is unapproved again.
    core.synced(
        "au-1",
        json!({ "op": "patch", "fields": { "grants": ["edit-task", "dispatch"] } }),
    );
    assert_eq!(core.get()["approved"], false, "grants changed elsewhere");

    // So is one that raises its rate, or turns it off and on again.
    for fields in [json!({ "maxPerHour": 60 }), json!({ "enabled": false })] {
        let print = core.get()["fingerprint"].clone();
        core.call(
            "automation.approve",
            json!({ "project": "demo", "automation": "au-1", "fingerprint": print }),
        );
        assert_eq!(core.get()["approved"], true);
        core.synced("au-1", json!({ "op": "patch", "fields": fields }));
        assert_eq!(core.get()["approved"], false, "{fields} changed elsewhere");
    }
    // ...but its own operator's change is approved as written.
    core.call(
        "automation.set",
        json!({ "project": "demo", "name": "Mine", "trigger": { "on": "pr.merged" },
                "instructions": "Say what landed." }),
    );
    let mine = core.call("automation.list", json!({ "project": "demo" }))["automations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "Mine")
        .cloned()
        .unwrap();
    assert_eq!(mine["approved"], true, "{mine}");
}
