//! `events.subscribe` without the snapshot, over this core's whole API: the
//! same answer as the full one with every list emptied, for every caller.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::{EventConfig, StreamSlot};
use kernel::methods::{Caller, Transport};
use serde_json::{Value, json};

use crate::homes::Homes;

fn kernel() -> (Kernel, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let homes = Arc::new(Homes::new(dir.path().join("projects")));
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let table = crate::methods::table_with(homes);
    let k = Kernel::in_memory(info, table, EventConfig::default()).unwrap();
    (k, dir)
}

fn operator(k: &Kernel, method: &str, params: Value) -> Value {
    k.call(Caller::new(Transport::InProcess), method, params)
        .unwrap_or_else(|e| panic!("{method}: {}", e.message))
}

/// The answer line to `events.subscribe`, and whether a stream started.
fn subscribe(k: &Kernel, caller: Caller, params: &Value) -> (String, bool) {
    let request = json!({ "jsonrpc": "2.0", "id": 7, "method": "events.subscribe",
                          "params": params });
    let slot = StreamSlot::default();
    let answer = k.handle(caller, &request.to_string(), Some(&slot)).unwrap();
    (answer.to_string(), slot.take().is_some())
}

/// What a caller that skips the snapshot was always answered: the whole one,
/// each list emptied, whatever is not a list left as it is.
fn emptied(k: &Kernel) -> String {
    let mut snapshot = k.subscribe().unwrap().snapshot;
    for part in snapshot.as_object_mut().unwrap().values_mut() {
        if part.is_array() {
            *part = json!([]);
        }
    }
    json!({ "jsonrpc": "2.0", "id": 7, "result": snapshot }).to_string()
}

#[test]
fn skipping_the_snapshot_answers_the_full_one_emptied_for_every_caller() {
    let (k, dir) = kernel();
    let socket = Transport::Socket;
    let ways = [
        json!({ "snapshot": false }),
        json!({}),
        json!({ "snapshot": true }),
    ];
    for filled in [false, true] {
        if filled {
            operator(
                &k,
                "project.add",
                json!({ "path": dir.path(), "name": "p" }),
            );
            operator(&k, "task.create", json!({ "project": "p", "title": "x" }));
            operator(&k, "followup.add", json!({ "title": "Call the bank" }));
            let full = k.subscribe().unwrap().snapshot;
            for part in ["projects", "tasks", "followups"] {
                assert_eq!(full[part].as_array().unwrap().len(), 1, "{part}");
            }
        }
        let want = (emptied(&k), true);
        assert_eq!(subscribe(&k, Caller::new(socket), &ways[0]), want);
        for params in &ways {
            assert_eq!(subscribe(&k, Caller::phone(socket, 1), params), want);
        }
        let made = operator(&k, "token.create", json!({ "name": "t", "scope": "write" }));
        let token = Caller::token(socket, made["id"].as_i64().unwrap());
        for caller in [Caller::anonymous(socket), Caller::session(socket, 1), token] {
            for params in &ways {
                let (answer, streams) = subscribe(&k, caller, params);
                assert!(answer.contains("\"kind\":\"forbidden\""), "{answer}");
                assert!(!streams);
            }
        }
    }
}

/// Every part is a list, so an empty list is a true "nothing" for it.
#[test]
fn every_snapshot_part_is_a_list() {
    let (k, _dir) = kernel();
    for part in k.table().snapshot_parts() {
        assert_eq!((part.schema)()["type"], "array", "{}", part.name);
    }
}
