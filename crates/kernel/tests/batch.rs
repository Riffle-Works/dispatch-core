//! A batch: many writes in one transaction, their events held to commit.

use kernel::events::EventConfig;
use kernel::methods::{Caller, MethodTable, Transport, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use kernel::{CoreInfo, Kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddNote {
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct NoteAdded {
    text: String,
}

fn kernel() -> Kernel {
    let mut table = MethodTable::new();
    table.add_migrations(&[Migration {
        id: "notes/0001",
        sql: "CREATE TABLE notes (text TEXT NOT NULL UNIQUE);",
    }]);
    table.add_event(event::<NoteAdded>(
        "note.added",
        "A note was added.",
        "Append it.",
    ));
    table.add_event(event::<NoteAdded>(
        "notes.batch",
        "Notes were added.",
        "Read them again.",
    ));
    table.add(method("note.add", "Add a note.", |ctx, p: AddNote| {
        ctx.kernel.write(|w| {
            w.emit(
                "note.added",
                &NoteAdded {
                    text: p.text.clone(),
                },
            )?;
            w.conn()
                .execute("INSERT INTO notes (text) VALUES (?1)", [&p.text])?;
            Ok(json!({}))
        })
    }));
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Kernel::in_memory(info, table, EventConfig::default()).unwrap()
}

fn add(k: &Kernel, text: &str) -> Result<serde_json::Value, RpcError> {
    k.call(
        Caller::new(Transport::InProcess),
        "note.add",
        json!({ "text": text }),
    )
}

fn notes(k: &Kernel) -> i64 {
    k.read(|c| Ok(c.query_row("SELECT count(*) FROM notes", [], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn a_batch_is_one_commit_and_sends_only_what_quiet_lets_through() {
    let k = kernel();
    let mut heard = k.listen();
    let before = k.commits();
    k.batch(
        |e| e.kind == "note.added",
        || {
            for i in 0..50 {
                add(&k, &format!("n{i}"))?;
            }
            k.write(|w| w.emit("notes.batch", &NoteAdded { text: "50".into() }))?;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(k.commits() - before, 1, "fifty writes, one transaction");
    assert_eq!(notes(&k), 50);
    let kinds: Vec<String> = std::iter::from_fn(|| heard.try_recv().ok())
        .map(|e| e.kind.clone())
        .collect();
    assert_eq!(kinds, ["notes.batch"], "the per-note events stay quiet");
    assert_eq!(k.seq().unwrap(), 51, "but each is in the log");

    add(&k, "alone").unwrap();
    assert_eq!(k.commits() - before, 2, "outside a batch, a write commits");
    assert_eq!(heard.try_recv().unwrap().kind, "note.added");
}

#[test]
fn a_write_that_fails_in_a_batch_is_undone_alone() {
    let k = kernel();
    let out = k.batch(
        |_| false,
        || {
            add(&k, "a")?;
            assert!(add(&k, "a").is_err(), "a duplicate fails");
            add(&k, "b")?;
            Err::<(), _>(RpcError::internal("the batch's own error"))
        },
    );
    assert!(out.is_err(), "the batch answers what `f` did");
    assert_eq!(notes(&k), 2, "what succeeded stays");
    assert_eq!(k.seq().unwrap(), 2, "the failed write's event went with it");
}

#[test]
fn quietly_keeps_matching_events_from_subscribers_only_while_it_runs() {
    let k = kernel();
    let mut heard = k.listen();
    let before = k.commits();
    k.quietly(
        |e| e.data["text"] != "loud",
        || {
            add(&k, "a").unwrap();
            add(&k, "loud").unwrap();
        },
    );
    assert_eq!(k.commits() - before, 2, "each write still commits");
    add(&k, "after").unwrap();
    let texts: Vec<String> = std::iter::from_fn(|| heard.try_recv().ok())
        .map(|e| e.data["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(texts, ["loud", "after"]);
    assert_eq!(k.seq().unwrap(), 3, "all three are in the log");
}
