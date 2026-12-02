//! Step 5: the event log, snapshots, heartbeats and `missed`.

use std::sync::Arc;
use std::time::Duration;

use kernel::events::{EventConfig, StreamSlot, forward};
use kernel::methods::{Caller, MethodTable, Transport, event, method, snapshot};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use kernel::{CoreInfo, Kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddNote {
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct Note {
    id: i64,
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct NoteAdded {
    note: Note,
}

/// A tiny module: notes, with one method, one event and one snapshot part.
fn kernel(config: EventConfig) -> Arc<Kernel> {
    let mut table = MethodTable::new();
    table.add_migrations(&[Migration {
        id: "notes/0001",
        sql: "CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT NOT NULL);",
    }]);
    table.add_event(event::<NoteAdded>(
        "note.added",
        "A note was added.",
        "Append `note`.",
    ));
    table.add_snapshot(snapshot("notes", |conn| {
        let mut stmt = conn.prepare("SELECT id, text FROM notes ORDER BY id")?;
        let notes = stmt
            .query_map([], |r| {
                Ok(Note {
                    id: r.get(0)?,
                    text: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(notes)
    }));
    table.add(method("note.add", "Add a note.", |ctx, p: AddNote| {
        ctx.kernel.write(|w| {
            w.conn()
                .execute("INSERT INTO notes (text) VALUES (?1)", [&p.text])?;
            let note = Note {
                id: w.conn().last_insert_rowid(),
                text: p.text,
            };
            w.emit("note.added", &NoteAdded { note })?;
            Ok(json!({}))
        })
    }));
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Arc::new(Kernel::in_memory(info, table, config).unwrap())
}

fn add(k: &Kernel, text: &str) {
    k.call(
        Caller::new(Transport::InProcess),
        "note.add",
        json!({ "text": text }),
    )
    .unwrap();
}

fn subscribe(k: &Kernel, slot: &StreamSlot) -> Value {
    let out = k
        .handle(
            Caller::new(Transport::Socket),
            r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}"#,
            Some(slot),
        )
        .unwrap();
    out["result"].clone()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

#[tokio::test]
async fn a_subscriber_gets_a_snapshot_then_every_event_in_order() {
    let k = kernel(EventConfig::default());
    add(&k, "before");
    let slot = StreamSlot::default();
    let snap = subscribe(&k, &slot);
    assert_eq!(snap["seq"], 1);
    assert_eq!(snap["notes"], json!([{ "id": 1, "text": "before" }]));

    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(forward(slot.take().unwrap(), tx, Duration::from_secs(60)));
    for text in ["a", "b", "c"] {
        add(&k, text);
    }
    for (seq, text) in [(2, "a"), (3, "b"), (4, "c")] {
        let msg = parse(&rx.recv().await.unwrap());
        assert_eq!(msg["method"], "event");
        assert_eq!(msg["params"]["seq"], seq);
        assert_eq!(msg["params"]["type"], "note.added");
        assert_eq!(msg["params"]["note"]["text"], text);
        assert!(msg["params"]["atMs"].as_i64().unwrap() > 0);
    }
}

#[tokio::test]
async fn a_quiet_subscription_gets_heartbeats() {
    let k = kernel(EventConfig {
        buffer: 16,
        heartbeat: Duration::from_millis(30),
    });
    let slot = StreamSlot::default();
    subscribe(&k, &slot);
    let (tx, mut rx) = mpsc::channel(8);
    tokio::spawn(forward(slot.take().unwrap(), tx, k.config().heartbeat));
    let msg = parse(
        &tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        msg,
        json!({ "jsonrpc": "2.0", "method": "heartbeat", "params": { "seq": 0 } })
    );
}

#[tokio::test]
async fn a_slow_subscriber_gets_missed_and_recovers_with_a_fresh_snapshot() {
    let k = kernel(EventConfig {
        buffer: 8,
        heartbeat: Duration::from_secs(60),
    });
    let slot = StreamSlot::default();
    subscribe(&k, &slot);

    // The connection holds two lines and nobody reads it: a stalled client.
    let (tx, mut rx) = mpsc::channel(2);
    let forwarder = tokio::spawn(forward(slot.take().unwrap(), tx, k.config().heartbeat));
    for i in 0..100 {
        add(&k, &format!("n{i}"));
        tokio::task::yield_now().await;
    }

    let mut seen = Vec::new();
    while let Some(line) = rx.recv().await {
        seen.push(parse(&line));
    }
    forwarder.await.unwrap();
    let last = seen.last().unwrap();
    assert_eq!(last["method"], "missed", "the stream ends with `missed`");
    let delivered: Vec<u64> = seen[..seen.len() - 1]
        .iter()
        .map(|m| m["params"]["seq"].as_u64().unwrap())
        .collect();
    assert!(
        delivered.windows(2).all(|w| w[1] == w[0] + 1),
        "in order, no gaps: {delivered:?}"
    );
    assert_eq!(
        last["params"]["seq"].as_u64(),
        delivered.last().copied().or(Some(0))
    );
    assert!(delivered.len() < 100, "it really fell behind");

    // Recovery: a new subscription has everything.
    let snap = subscribe(&k, &slot);
    assert_eq!(snap["seq"], 100);
    assert_eq!(snap["notes"].as_array().unwrap().len(), 100);
}

#[tokio::test]
async fn a_failed_write_emits_nothing() {
    let k = kernel(EventConfig::default());
    let slot = StreamSlot::default();
    subscribe(&k, &slot);
    let sub = slot.take().unwrap();
    let result: Result<(), RpcError> = k.write(|w| {
        w.emit(
            "note.added",
            &NoteAdded {
                note: Note {
                    id: 9,
                    text: "x".into(),
                },
            },
        )?;
        Err(RpcError::conflict("refused"))
    });
    assert!(result.is_err());
    assert_eq!(k.seq().unwrap(), 0, "the event rolled back with the write");
    let mut rx = sub.rx;
    assert!(rx.try_recv().is_err(), "and nobody heard it");
}

#[test]
fn subscribing_in_process_is_refused_with_a_hint() {
    let k = kernel(EventConfig::default());
    let err = k
        .call(
            Caller::new(Transport::InProcess),
            "events.subscribe",
            json!({}),
        )
        .unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::Unavailable);
}

#[test]
fn events_and_the_snapshot_are_in_the_schema() {
    let k = kernel(EventConfig::default());
    let doc = kernel::schema::openrpc("test", k.table());
    assert_eq!(doc["x-events"][0]["name"], "note.added");
    assert_eq!(doc["x-events"][0]["apply"], "Append `note`.");
    let sub = doc["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "events.subscribe");
    let result = &sub.unwrap()["result"]["schema"];
    assert_eq!(result["required"], json!(["seq", "notes"]));
    assert_eq!(result["properties"]["notes"]["type"], "array");
}

#[tokio::test]
async fn a_subscriber_may_skip_the_snapshot_and_still_hear_every_event() {
    let k = kernel(EventConfig::default());
    add(&k, "before");
    let slot = StreamSlot::default();
    let out = k
        .handle(
            Caller::new(Transport::Socket),
            r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{"snapshot":false}}"#,
            Some(&slot),
        )
        .unwrap();
    assert_eq!(out["result"]["seq"], 1);
    assert_eq!(out["result"]["notes"], json!([]));
    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(forward(slot.take().unwrap(), tx, Duration::from_secs(60)));
    add(&k, "after");
    let event = parse(&rx.recv().await.unwrap());
    assert_eq!(event["params"]["seq"], 2);
}
