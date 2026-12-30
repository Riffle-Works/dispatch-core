//! Step 5: the event log, snapshots, heartbeats and `missed`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    counted_kernel(config).0
}

/// [`kernel`], and how often its snapshot part was read.
fn counted_kernel(config: EventConfig) -> (Arc<Kernel>, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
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
    table.add_snapshot(snapshot("notes", move |conn| {
        counted.fetch_add(1, Ordering::Relaxed);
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
    let kernel = Arc::new(Kernel::in_memory(info, table, config).unwrap());
    (kernel, reads)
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

const NO_SNAPSHOT: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{"snapshot":false}}"#;

#[test]
fn a_part_nobody_gets_is_not_read() {
    let (k, reads) = counted_kernel(EventConfig::default());
    add(&k, "one");
    let slot = StreamSlot::default();
    let socket = Caller::new(Transport::Socket);
    let phone = Caller::phone(Transport::Socket, 1);
    let with_it = NO_SNAPSHOT.replace("false", "true");
    let plain = r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}"#;
    for (caller, text) in [
        (socket, NO_SNAPSHOT),
        (phone, NO_SNAPSHOT),
        (phone, plain),
        (phone, &with_it),
    ] {
        let out = k.handle(caller, text, Some(&slot)).unwrap();
        assert_eq!(
            out.to_string(),
            r#"{"jsonrpc":"2.0","id":1,"result":{"seq":1,"notes":[]}}"#
        );
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    for text in [plain, &with_it] {
        let out = k.handle(socket, text, Some(&slot)).unwrap();
        assert_eq!(out["result"]["notes"][0]["text"], "one");
    }
    assert_eq!(reads.load(Ordering::Relaxed), 2);
}

/// Subscribers join while others write, alone and in batches: each hears
/// every event after the `seq` it was answered with, once and in order.
#[test]
fn nothing_is_lost_or_doubled_when_subscribing_while_others_write() {
    const WRITERS: usize = 4;
    const EACH: usize = 300;
    const TOTAL: u64 = (WRITERS * EACH) as u64;
    let k = kernel(EventConfig {
        buffer: 2 * WRITERS * EACH,
        heartbeat: Duration::from_secs(60),
    });
    let plain = NO_SNAPSHOT.replace("false", "true");
    let start = std::sync::Barrier::new(WRITERS + 2);
    // How many joined midway. Writers wait for one more every 30 events, so
    // they cannot finish before the subscribers get a turn.
    let midway = std::sync::atomic::AtomicUsize::new(0);
    let paced = |written: usize| {
        while midway.load(Ordering::Relaxed) < written / 30 {
            std::thread::yield_now();
        }
    };
    let joined: Vec<(u64, kernel::events::Subscription)> = std::thread::scope(|s| {
        for w in 0..WRITERS {
            let (k, start, paced) = (&k, &start, &paced);
            s.spawn(move || {
                start.wait();
                if w % 2 == 0 {
                    for i in 0..EACH {
                        paced(i);
                        add(k, &format!("{w}-{i}"));
                    }
                    return;
                }
                for b in 0..EACH / 10 {
                    paced(b * 10);
                    k.batch(
                        |_| false,
                        || {
                            (0..10).for_each(|i| add(k, &format!("{w}-{b}-{i}")));
                            Ok(())
                        },
                    )
                    .unwrap();
                }
            });
        }
        let readers: Vec<_> = [NO_SNAPSHOT, &plain]
            .into_iter()
            .map(|text| {
                let (k, start, midway) = (&k, &start, &midway);
                s.spawn(move || {
                    start.wait();
                    let mut subs = Vec::new();
                    loop {
                        let slot = StreamSlot::default();
                        let out = k
                            .handle(Caller::new(Transport::Socket), text, Some(&slot))
                            .unwrap();
                        let seq = out["result"]["seq"].as_u64().unwrap();
                        subs.push((seq, slot.take().unwrap()));
                        if seq == TOTAL {
                            return subs;
                        }
                        if seq > 0 {
                            midway.fetch_add(1, Ordering::Relaxed);
                        }
                        std::thread::sleep(Duration::from_micros(200));
                    }
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|r| r.join().unwrap())
            .collect()
    });
    let while_writing = joined.iter().filter(|(s, _)| (1..TOTAL).contains(s));
    assert!(
        while_writing.count() > 5,
        "they really joined while others wrote"
    );
    for (seq, mut sub) in joined {
        assert_eq!(sub.seq, seq);
        // Read straight off the bus: the forwarder would hide a double.
        let mut heard = Vec::new();
        while let Ok(event) = sub.rx.try_recv() {
            heard.push(event.seq);
        }
        assert_eq!(heard, (seq + 1..=TOTAL).collect::<Vec<_>>());
    }
}
