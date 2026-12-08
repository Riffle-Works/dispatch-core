//! Step C0 through the API, in process: a lane's write goes through
//! `collection::write`, is announced as `collection.changed`, shows in the
//! `collections` snapshot part and in `collection.list`, and a refusal
//! reaches the caller as an error of the kind the rules named.

use std::sync::Arc;

use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::ErrorKind;
use kernel::{Kernel, rpc::RpcError};
use serde_json::{Value, json};

use super::write;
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

    fn call(&self, method: &str, params: Value) -> Value {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn write(&self, kind: &str, id: &str, op: Value) -> Result<home::collection::Item, RpcError> {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        write(&self.board, &ctx, &project, kind, id, op)
    }
}

#[test]
fn a_write_is_announced_listed_and_in_the_snapshot() {
    let core = Core::new();
    let mut sub = core.kernel.subscribe().unwrap();
    let item = core
        .write(
            "label",
            "l-1",
            json!({ "op": "put", "value": { "name": "bug" } }),
        )
        .unwrap();
    assert_eq!(item.value, json!({ "name": "bug" }));

    let event = sub.rx.try_recv().unwrap();
    assert_eq!(event.kind, "collection.changed");
    assert_eq!(event.data["kind"], "label");
    assert_eq!(event.data["id"], "l-1");
    assert_eq!(event.data["item"]["value"]["name"], "bug");
    assert!(event.data["project"].is_string());

    let listed = core.call(
        "collection.list",
        json!({ "project": "demo", "kind": "label" }),
    );
    assert_eq!(listed["items"][0]["id"], "l-1");
    assert_eq!(listed["items"][0]["item"]["value"]["name"], "bug");

    let snapshot = core.kernel.subscribe().unwrap().snapshot;
    assert_eq!(snapshot["collections"][0]["kind"], "label");
    assert_eq!(snapshot["collections"][0]["id"], "l-1");
}

#[test]
fn a_removed_item_leaves_the_list_and_the_snapshot() {
    let core = Core::new();
    core.write(
        "cycle",
        "c-1",
        json!({ "op": "put", "value": { "number": 1, "start": "2026-12-07", "end": "2026-12-20" } }),
    )
        .unwrap();
    let gone = core
        .write("cycle", "c-1", json!({ "op": "remove" }))
        .unwrap();
    assert!(gone.removed);
    let listed = core.call(
        "collection.list",
        json!({ "project": "demo", "kind": "cycle" }),
    );
    assert_eq!(listed["items"], json!([]));
    let snapshot = core.kernel.subscribe().unwrap().snapshot;
    assert_eq!(snapshot["collections"], json!([]));
}

#[test]
fn refusals_reach_the_caller_as_the_kind_said() {
    let core = Core::new();
    let missing = core
        .write("label", "l-9", json!({ "op": "remove" }))
        .unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound);
    let bad = core
        .write("label", "l-9", json!({ "op": "put", "value": 3 }))
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidParams);
    let unknown = core
        .write("spaceship", "s-1", json!({ "op": "remove" }))
        .unwrap_err();
    assert_eq!(unknown.kind, ErrorKind::InvalidParams);
    assert!(unknown.message.contains("label"), "{}", unknown.message);
}

#[test]
fn listing_an_unknown_kind_is_refused() {
    let core = Core::new();
    let err = core
        .kernel
        .call(
            Caller::new(Transport::InProcess),
            "collection.list",
            json!({ "project": "demo", "kind": "spaceship" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
}
