//! Webhooks and their deliveries in the machine database.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::Serialize;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "webhooks/0001-hooks",
    sql: "CREATE TABLE webhooks (
              id INTEGER PRIMARY KEY,
              project TEXT NOT NULL,
              url TEXT NOT NULL,
              secret TEXT NOT NULL,
              events TEXT NOT NULL,
              cursor INTEGER NOT NULL,
              created_ms INTEGER NOT NULL
          );
          CREATE TABLE webhook_deliveries (
              id INTEGER PRIMARY KEY,
              hook INTEGER NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
              event_seq INTEGER NOT NULL,
              kind TEXT NOT NULL,
              body TEXT NOT NULL,
              attempts INTEGER NOT NULL DEFAULT 0,
              next_ms INTEGER,
              state TEXT NOT NULL,
              status INTEGER,
              error TEXT,
              created_ms INTEGER NOT NULL
          );
          CREATE INDEX webhook_deliveries_due ON webhook_deliveries (state, next_ms);",
}];

/// A hook as listed: never its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hook {
    pub id: i64,
    pub project: String,
    pub url: String,
    pub events: Vec<String>,
    pub created_ms: i64,
}

/// A hook with what delivering needs.
#[derive(Debug, Clone)]
pub struct Armed {
    pub hook: Hook,
    pub secret: String,
    pub cursor: i64,
}

/// One delivery as listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub id: i64,
    pub hook: i64,
    pub kind: String,
    /// `pending`, `delivered` or `failed` (out of tries).
    pub state: String,
    pub attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<i64>,
    /// The receiver's last HTTP status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn armed(r: &rusqlite::Row<'_>) -> rusqlite::Result<Armed> {
    let events: String = r.get(4)?;
    Ok(Armed {
        hook: Hook {
            id: r.get(0)?,
            project: r.get(1)?,
            url: r.get(2)?,
            events: serde_json::from_str(&events).unwrap_or_default(),
            created_ms: r.get(6)?,
        },
        secret: r.get(3)?,
        cursor: r.get(5)?,
    })
}

const HOOK: &str = "id, project, url, secret, events, cursor, created_ms";

pub fn add(
    conn: &Connection,
    project: &str,
    url: &str,
    secret: &str,
    events: &[String],
    now: i64,
) -> Result<Hook, RpcError> {
    // From the next event on: a new hook is not sent the past.
    let cursor: i64 =
        conn.query_row("SELECT coalesce(max(seq), 0) FROM events", [], |r| r.get(0))?;
    let events = serde_json::to_string(events).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT INTO webhooks (project, url, secret, events, cursor, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![project, url, secret, events, cursor, now],
    )?;
    Ok(one(conn, conn.last_insert_rowid())?
        .ok_or_else(|| RpcError::internal("webhook not kept"))?
        .hook)
}

pub fn one(conn: &Connection, id: i64) -> Result<Option<Armed>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {HOOK} FROM webhooks WHERE id = ?1"),
            [id],
            armed,
        )
        .optional()?)
}

pub fn all(conn: &Connection, project: Option<&str>) -> Result<Vec<Armed>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {HOOK} FROM webhooks WHERE ?1 IS NULL OR project = ?1 ORDER BY id"
    ))?;
    let rows = stmt.query_map([project], armed)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn remove(conn: &Connection, id: i64) -> Result<bool, RpcError> {
    conn.execute("DELETE FROM webhook_deliveries WHERE hook = ?1", [id])?;
    Ok(conn.execute("DELETE FROM webhooks WHERE id = ?1", [id])? > 0)
}

/// The last event every hook has queued: older events are no longer
/// needed for webhooks. Every event when there are no hooks.
pub fn queued_by_all(conn: &Connection) -> Result<u64, RpcError> {
    let floor: i64 = conn.query_row(
        "SELECT coalesce((SELECT min(cursor) FROM webhooks), (SELECT max(seq) FROM events), 0)",
        [],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(floor).unwrap_or_default())
}

/// Events after `cursor`, oldest first, at most `limit`.
pub fn events_after(
    conn: &Connection,
    cursor: i64,
    limit: i64,
) -> Result<Vec<(i64, String, String, i64)>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT seq, type, data, at_ms FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![cursor, limit], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn set_cursor(conn: &Connection, hook: i64, cursor: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE webhooks SET cursor = ?2 WHERE id = ?1",
        rusqlite::params![hook, cursor],
    )?;
    Ok(())
}

pub fn enqueue(
    conn: &Connection,
    hook: i64,
    seq: i64,
    kind: &str,
    body: &str,
    now: i64,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO webhook_deliveries (hook, event_seq, kind, body, next_ms, state, created_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?5)",
        rusqlite::params![hook, seq, kind, body, now],
    )?;
    Ok(())
}

/// A delivery due to be tried: its id, hook, kind, body and tries so far.
pub type Due = (i64, i64, String, String, u32);

pub fn due(conn: &Connection, now: i64, limit: i64) -> Result<Vec<Due>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, hook, kind, body, attempts FROM webhook_deliveries
         WHERE state = 'pending' AND next_ms <= ?1 ORDER BY next_ms, id LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![now, limit], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Record a try: its HTTP status or error, and when to try next (`None`
/// when it was delivered or is out of tries).
pub fn tried(
    conn: &Connection,
    id: i64,
    attempts: u32,
    state: &str,
    next_ms: Option<i64>,
    status: Option<u16>,
    error: Option<&str>,
) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE webhook_deliveries SET attempts = ?2, state = ?3, next_ms = ?4, status = ?5, error = ?6
         WHERE id = ?1",
        rusqlite::params![id, attempts, state, next_ms, status, error],
    )?;
    Ok(())
}

pub fn deliveries(conn: &Connection, hook: i64, limit: i64) -> Result<Vec<Delivery>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, hook, kind, state, attempts, next_ms, status, error FROM webhook_deliveries
         WHERE hook = ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![hook, limit], |r| {
        Ok(Delivery {
            id: r.get(0)?,
            hook: r.get(1)?,
            kind: r.get(2)?,
            state: r.get(3)?,
            attempts: r.get(4)?,
            next_ms: r.get(5)?,
            status: r.get(6)?,
            error: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
