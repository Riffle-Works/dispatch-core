//! Watches as stored: one row each, its spec as JSON beside where it
//! stands. Rows outlive the core, so a restart picks every live watch up.

use kernel::Write;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

use super::{ChangedEvent, Spec, Watch};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "watch/0001-watches",
    sql: "CREATE TABLE watches (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              spec TEXT NOT NULL,
              what TEXT NOT NULL,
              state TEXT NOT NULL,
              approved TEXT,
              gate TEXT,
              action TEXT,
              conversation TEXT,
              started_at_ms INTEGER NOT NULL,
              expires_at_ms INTEGER,
              last_poll_ms INTEGER,
              last_output TEXT,
              fired INTEGER NOT NULL DEFAULT 0,
              fired_at TEXT NOT NULL DEFAULT '[]',
              last_fired_ms INTEGER,
              last_text TEXT,
              ended TEXT,
              updated_at_ms INTEGER NOT NULL
          );",
}];

/// A watch's row: its spec and where it stands.
#[derive(Debug, Clone)]
pub struct Row {
    pub spec: Spec,
    pub what: String,
    pub state: String,
    pub approved: Option<String>,
    pub gate: Option<String>,
    pub action: Option<String>,
    pub conversation: Option<String>,
    pub started_at_ms: i64,
    pub expires_at_ms: Option<i64>,
    pub last_poll_ms: Option<i64>,
    pub last_output: Option<String>,
    pub fired: u32,
    pub fired_at: Vec<i64>,
    pub last_fired_ms: Option<i64>,
    pub last_text: Option<String>,
    pub ended: Option<String>,
}

impl Row {
    /// The row as clients see it.
    pub fn view(&self) -> Watch {
        let s = &self.spec;
        Watch {
            id: s.id.clone(),
            title: s.title.clone(),
            command: s.command.clone(),
            on: s.on.clone(),
            every_secs: s.every_secs,
            until: s.until,
            target: s.target.clone(),
            project: s.project.clone(),
            what: self.what.clone(),
            state: self.state.clone(),
            approved: self.approved.clone(),
            ended: self.ended.clone(),
            started_at_ms: self.started_at_ms,
            expires_at_ms: self.expires_at_ms,
            fired: self.fired,
            last_fired_ms: self.last_fired_ms,
            last_text: self.last_text.clone(),
        }
    }
}

const COLUMNS: &str = "spec, what, state, approved, gate, action, conversation, started_at_ms, \
    expires_at_ms, last_poll_ms, last_output, fired, fired_at, last_fired_ms, last_text, ended";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let spec: String = r.get(0)?;
    let fired_at: String = r.get(12)?;
    Ok(Row {
        spec: serde_json::from_str(&spec).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?,
        what: r.get(1)?,
        state: r.get(2)?,
        approved: r.get(3)?,
        gate: r.get(4)?,
        action: r.get(5)?,
        conversation: r.get(6)?,
        started_at_ms: r.get(7)?,
        expires_at_ms: r.get(8)?,
        last_poll_ms: r.get(9)?,
        last_output: r.get(10)?,
        fired: r.get(11)?,
        fired_at: serde_json::from_str(&fired_at).unwrap_or_default(),
        last_fired_ms: r.get(13)?,
        last_text: r.get(14)?,
        ended: r.get(15)?,
    })
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Row>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM watches WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

pub fn find(conn: &Connection, id: &str) -> Result<Row, RpcError> {
    get(conn, id)?.ok_or_else(|| RpcError::not_found(format!("no watch `{id}`")))
}

/// Every watch not ended, oldest first; with `ended`, the last day's
/// ended ones too.
pub fn list(conn: &Connection, ended: bool) -> Result<Vec<Row>, RpcError> {
    let since = kernel::now_ms() - 86_400_000;
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM watches
         WHERE state != 'ended' OR (?1 AND updated_at_ms >= ?2) ORDER BY n"
    ))?;
    let rows = stmt.query_map((ended, since), row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Say a watch changed.
pub fn changed(w: &mut Write<'_>, id: &str) -> Result<Watch, RpcError> {
    let watch = find(w.conn(), id)?.view();
    w.emit(
        "watch.changed",
        &ChangedEvent {
            watch: watch.clone(),
        },
    )?;
    Ok(watch)
}

/// Where a new watch starts.
pub struct New<'a> {
    pub spec: &'a Spec,
    pub what: &'a str,
    pub state: &'a str,
    pub approved: Option<&'a str>,
    pub conversation: Option<&'a str>,
}

/// Add a watch, or, when it is there already (asked for, then approved),
/// leave it as it is.
pub fn insert(w: &mut Write<'_>, n: &New<'_>) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let spec = serde_json::to_string(n.spec).map_err(|e| RpcError::internal(e.to_string()))?;
    w.conn().execute(
        "INSERT OR IGNORE INTO watches
           (id, spec, what, state, approved, conversation, started_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        (
            &n.spec.id,
            &spec,
            n.what,
            n.state,
            n.approved,
            n.conversation,
            now,
        ),
    )?;
    Ok(())
}

/// Start watching: from now, until it expires.
pub fn activate(w: &mut Write<'_>, id: &str, approved: &str) -> Result<Watch, RpcError> {
    let now = kernel::now_ms();
    let r = find(w.conn(), id)?;
    if r.state != "asking" {
        return Ok(r.view());
    }
    let expires = super::rules::expires_at(now, r.spec.expires_in_mins);
    w.conn().execute(
        "UPDATE watches SET state = 'active', approved = ?2, started_at_ms = ?3,
           expires_at_ms = ?4, updated_at_ms = ?3 WHERE id = ?1",
        (id, approved, now, expires),
    )?;
    changed(w, id)
}

/// End a watch, saying why. A watch already ended keeps its first reason.
pub fn end(w: &mut Write<'_>, id: &str, why: &str) -> Result<bool, RpcError> {
    let n = w.conn().execute(
        "UPDATE watches SET state = 'ended', ended = ?2, updated_at_ms = ?3
         WHERE id = ?1 AND state != 'ended'",
        (id, why, kernel::now_ms()),
    )?;
    if n > 0 {
        changed(w, id)?;
    }
    Ok(n > 0)
}

pub fn set_gate(conn: &Connection, id: &str, gate: &str) -> Result<(), RpcError> {
    conn.execute("UPDATE watches SET gate = ?2 WHERE id = ?1", (id, gate))?;
    Ok(())
}

pub fn set_action(conn: &Connection, id: &str, action: &str) -> Result<(), RpcError> {
    conn.execute("UPDATE watches SET action = ?2 WHERE id = ?1", (id, action))?;
    Ok(())
}

/// Remember a poll: when, and the output a change is judged against.
pub fn polled(conn: &Connection, id: &str, output: Option<&str>) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE watches SET last_poll_ms = ?2, last_output = ?3 WHERE id = ?1",
        (id, kernel::now_ms(), output),
    )?;
    Ok(())
}

/// Remember a firing.
pub fn fired(
    conn: &Connection,
    id: &str,
    fired_at: &[i64],
    text: &str,
    now: i64,
) -> Result<(), RpcError> {
    let at = serde_json::to_string(fired_at).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "UPDATE watches SET fired = fired + 1, fired_at = ?2, last_fired_ms = ?3,
           last_text = ?4, updated_at_ms = ?3 WHERE id = ?1",
        (id, at, now, text),
    )?;
    Ok(())
}
