//! Tokens through the method table, with a token caller made in process.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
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
    let k = Kernel::in_memory(
        info,
        crate::methods::table_with(homes),
        EventConfig::default(),
    )
    .unwrap();
    (k, dir)
}

fn operator(k: &Kernel, method: &str, params: Value) -> Value {
    k.call(Caller::new(Transport::InProcess), method, params)
        .unwrap_or_else(|e| panic!("{method}: {}", e.message))
}

fn as_token(k: &Kernel, id: i64, method: &str, params: Value) -> Result<Value, RpcError> {
    k.call(Caller::token(Transport::InProcess, id), method, params)
}

#[test]
fn a_read_token_reads_and_is_refused_on_a_write() {
    let (k, dir) = kernel();
    operator(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let made = operator(
        &k,
        "token.create",
        json!({ "name": "script", "scope": "read" }),
    );
    let token = made["token"].as_str().unwrap();
    assert!(token.starts_with("dpt_"));
    let id = made["id"].as_i64().unwrap();

    assert!(as_token(&k, id, "task.list", json!({ "project": "p" })).is_ok());
    let e = as_token(
        &k,
        id,
        "task.create",
        json!({ "project": "p", "title": "x" }),
    )
    .unwrap_err();
    assert!(e.message.contains("read token"), "{}", e.message);
    // No token mints tokens or stops the core, whatever its scope.
    assert!(
        as_token(
            &k,
            id,
            "token.create",
            json!({ "name": "n", "scope": "write" })
        )
        .is_err()
    );

    // The list never shows the secret.
    let listed = operator(&k, "token.list", json!({}));
    assert!(!listed.to_string().contains(token));
    assert_eq!(listed["tokens"][0]["scope"], "read");
}

#[test]
fn a_write_token_writes_until_it_is_revoked() {
    let (k, dir) = kernel();
    operator(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let made = operator(
        &k,
        "token.create",
        json!({ "name": "ci", "scope": "write" }),
    );
    let id = made["id"].as_i64().unwrap();
    let task = as_token(
        &k,
        id,
        "task.create",
        json!({ "project": "p", "title": "x" }),
    )
    .unwrap();
    assert_eq!(task["task"]["fields"]["title"], "x", "{task}");
    let revoked = operator(&k, "token.revoke", json!({ "id": id }));
    assert_eq!(revoked["revoked"], true);
    let e = as_token(&k, id, "task.list", json!({ "project": "p" })).unwrap_err();
    assert!(e.message.contains("revoked"), "{}", e.message);
}

#[test]
fn an_expired_token_is_refused() {
    let (k, _dir) = kernel();
    let made = operator(
        &k,
        "token.create",
        json!({ "name": "old", "scope": "read", "expiresDays": 0 }),
    );
    let id = made["id"].as_i64().unwrap();
    assert!(as_token(&k, id, "project.list", json!({})).is_err());
    let blank = json!({ "name": " ", "scope": "read" });
    let refused = k.call(Caller::new(Transport::InProcess), "token.create", blank);
    assert!(refused.is_err());
}

#[test]
fn a_token_never_acts_as_the_operator_or_a_session() {
    let (k, dir) = kernel();
    operator(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let made = operator(&k, "token.create", json!({ "name": "w", "scope": "write" }));
    let id = made["id"].as_i64().unwrap();
    // The operator's own methods, a session's, and the core's controls.
    for (m, params) in [
        ("project.add", json!({ "path": dir.path(), "name": "q" })),
        ("project.remove", json!({ "project": "p" })),
        ("token.revoke", json!({ "id": id })),
        ("session.list", json!({})),
        ("session.label", json!({ "label": "mine" })),
        ("events.subscribe", json!({})),
        ("core.stop", json!({})),
    ] {
        let e = as_token(&k, id, m, params).unwrap_err();
        assert_eq!(
            e.kind,
            kernel::rpc::ErrorKind::Forbidden,
            "{m}: {}",
            e.message
        );
    }
}

#[test]
fn only_a_hash_of_a_token_is_kept() {
    let (k, _dir) = kernel();
    let made = operator(&k, "token.create", json!({ "name": "s", "scope": "read" }));
    let token = made["token"].as_str().unwrap().to_owned();
    let rows: Vec<String> = k
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT name || hash || scope FROM api_tokens")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].contains(&token));
    assert!(rows[0].contains(&sessions::tokens::hash(&token)));
}
