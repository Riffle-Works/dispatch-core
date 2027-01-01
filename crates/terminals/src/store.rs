//! Terminal records in the machine database: what was started, where, and
//! how it ended. The list survives a core restart; the live parts (the
//! holder connection, the screen) are rebuilt from the holders.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::status::Status;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "terminals/0001-terminals",
        sql: "CREATE TABLE terminals (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              name TEXT,
              argv TEXT NOT NULL,
              cwd TEXT NOT NULL,
              pid INTEGER,
              state TEXT NOT NULL,
              reason TEXT,
              exit_code INTEGER,
              keep INTEGER NOT NULL DEFAULT 0,
              started_at_ms INTEGER NOT NULL,
              ended_at_ms INTEGER
          );",
    },
    Migration {
        id: "terminals/0002-status",
        sql: "ALTER TABLE terminals ADD COLUMN status TEXT;",
    },
    Migration {
        id: "terminals/0003-parents",
        sql: "ALTER TABLE terminals ADD COLUMN parent TEXT;
              ALTER TABLE terminals ADD COLUMN outlive INTEGER NOT NULL DEFAULT 0;",
    },
    Migration {
        id: "terminals/0004-conversation",
        sql: "ALTER TABLE terminals ADD COLUMN conversation TEXT;",
    },
];

/// Where a terminal is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Its holder is being started. Never listed.
    Starting,
    /// Its program runs (or ran and its exit is not collected yet).
    Live,
    /// Its program ended; its output can still be read.
    Ended,
}

/// Why a terminal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    /// The program exited on its own.
    Exited,
    /// It was ended through `terminal.kill`.
    Killed,
    /// Its holder disappeared without reporting an exit (the machine
    /// restarted, or someone killed the holder).
    Lost,
    /// The program could not be started.
    Failed,
}

/// A terminal the core started.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Terminal {
    /// Stable id, such as `t3`.
    pub id: String,
    /// A name given when it was started.
    pub name: Option<String>,
    /// What runs in it: the program and its arguments.
    pub argv: Vec<String>,
    /// The folder it started in.
    pub cwd: String,
    /// The program's process id while it runs.
    pub pid: Option<u32>,
    pub state: State,
    /// Set once it ended.
    pub reason: Option<Reason>,
    /// The program's exit code, when it exited.
    pub exit_code: Option<u32>,
    /// Restart a shell in its folder if its program is lost.
    pub keep: bool,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    /// What the program last reported through the status signal (OSC
    /// 7501), while it runs. `null` when it reported nothing.
    pub status: Option<Status>,
    /// The session that started it, when one did (not the operator). It is
    /// that session's child: ended with it, and its parent hears when it
    /// needs attention or ends.
    pub parent: Option<String>,
    /// Keep running when its parent ends.
    pub outlive: bool,
    /// The Overseer conversation its command was run from, when it was
    /// (`overseer.runCommand`).
    pub conversation: Option<String>,
}

const COLUMNS: &str = "id, name, argv, cwd, pid, state, reason, exit_code, keep, started_at_ms, \
                       ended_at_ms, status, parent, outlive, conversation";

fn text<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn word<T: for<'de> Deserialize<'de>>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Terminal> {
    let argv: String = row.get(2)?;
    let reason: Option<String> = row.get(6)?;
    Ok(Terminal {
        id: row.get(0)?,
        name: row.get(1)?,
        argv: serde_json::from_str(&argv).unwrap_or_default(),
        cwd: row.get(3)?,
        pid: row.get(4)?,
        state: word(&row.get::<_, String>(5)?)?,
        reason: reason.as_deref().map(word).transpose()?,
        exit_code: row.get(7)?,
        keep: row.get(8)?,
        started_at_ms: row.get(9)?,
        ended_at_ms: row.get(10)?,
        status: row
            .get::<_, Option<String>>(11)?
            .and_then(|s| serde_json::from_str(&s).ok()),
        parent: row.get(12)?,
        outlive: row.get(13)?,
        conversation: row.get(14)?,
    })
}

/// Every terminal but those still starting, oldest first.
pub fn list(conn: &Connection) -> Result<Vec<Terminal>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM terminals WHERE state != 'starting' ORDER BY n"
    ))?;
    let rows = stmt.query_map([], from_row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Terminals whose holder should still be running.
pub fn unfinished(conn: &Connection) -> Result<Vec<Terminal>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM terminals WHERE state != 'ended' ORDER BY n"
    ))?;
    let rows = stmt.query_map([], from_row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Terminal>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM terminals WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?)
}

/// Find a terminal by id, or by name (the newest with that name).
pub fn find(conn: &Connection, key: &str) -> Result<Terminal, RpcError> {
    if let Some(found) = get(conn, key)? {
        return Ok(found);
    }
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM terminals WHERE name = ?1 AND state != 'starting' \
             ORDER BY n DESC LIMIT 1"
        ),
        [key],
        from_row,
    )
    .optional()?
    .ok_or_else(|| {
        RpcError::not_found(format!("no terminal `{key}`"))
            .hint("`dispatch-core terminal list` shows them.")
    })
}

/// What a new terminal starts with.
#[derive(Debug, Clone)]
pub struct New {
    pub name: Option<String>,
    pub argv: Vec<String>,
    pub cwd: String,
    pub keep: bool,
    pub parent: Option<String>,
    pub outlive: bool,
    pub conversation: Option<String>,
}

/// `name`, or `name-2`, `name-3`… when a terminal that has not ended has
/// it, so [`insert`] takes it.
pub fn free_name(conn: &Connection, name: &str) -> Result<String, RpcError> {
    let mut stmt = conn
        .prepare("SELECT EXISTS (SELECT 1 FROM terminals WHERE name = ?1 AND state != 'ended')")?;
    let mut free = name.to_owned();
    let mut n = 2;
    while stmt.query_row([&free], |r| r.get(0))? {
        free = format!("{name}-{n}");
        n += 1;
    }
    Ok(free)
}

/// Record a terminal as starting and return its id.
pub fn insert(conn: &Connection, new: &New, now_ms: i64) -> Result<String, RpcError> {
    if let Some(name) = &new.name {
        let taken: Option<String> = conn
            .query_row(
                "SELECT id FROM terminals WHERE name = ?1 AND state != 'ended'",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = taken {
            return Err(
                RpcError::conflict(format!("terminal `{id}` already runs as `{name}`"))
                    .hint("Pick another name, or kill that one first."),
            );
        }
    }
    conn.execute(
        "INSERT INTO terminals (id, name, argv, cwd, state, keep, started_at_ms, parent, outlive,
                                conversation)
         VALUES ('', ?1, ?2, ?3, 'starting', ?4, ?5, ?6, ?7, ?8)",
        (
            &new.name,
            serde_json::to_string(&new.argv).unwrap_or_default(),
            &new.cwd,
            new.keep,
            now_ms,
            &new.parent,
            new.outlive,
            &new.conversation,
        ),
    )?;
    let n = conn.last_insert_rowid();
    let id = format!("t{n}");
    conn.execute("UPDATE terminals SET id = ?1 WHERE n = ?2", (&id, n))?;
    Ok(id)
}

/// The program started with this pid.
pub fn set_live(conn: &Connection, id: &str, pid: u32) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE terminals SET state = 'live', pid = ?2, reason = NULL, exit_code = NULL,
             ended_at_ms = NULL WHERE id = ?1",
        (id, pid),
    )?;
    Ok(())
}

pub fn set_ended(
    conn: &Connection,
    id: &str,
    reason: Reason,
    exit_code: Option<u32>,
    now_ms: i64,
) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE terminals SET state = 'ended', pid = NULL, reason = ?2, exit_code = ?3,
             ended_at_ms = ?4, status = NULL WHERE id = ?1",
        (id, text(&reason), exit_code, now_ms),
    )?;
    Ok(())
}

/// Another program took this terminal: it is no longer the command a
/// conversation ran.
pub fn replace_program(conn: &Connection, id: &str, argv: &[String]) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE terminals SET argv = ?2, conversation = NULL WHERE id = ?1",
        (id, serde_json::to_string(argv).unwrap_or_default()),
    )?;
    Ok(())
}

pub fn set_status(conn: &Connection, id: &str, status: Option<&Status>) -> Result<(), RpcError> {
    let json = status.map(|s| serde_json::to_string(s).unwrap_or_default());
    conn.execute("UPDATE terminals SET status = ?2 WHERE id = ?1", (id, json))?;
    Ok(())
}

pub fn set_keep(conn: &Connection, id: &str, keep: bool) -> Result<(), RpcError> {
    conn.execute("UPDATE terminals SET keep = ?2 WHERE id = ?1", (id, keep))?;
    Ok(())
}

/// Running children of `parent` that end with it.
pub fn dependents(conn: &Connection, parent: &str) -> Result<Vec<String>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM terminals WHERE parent = ?1 AND outlive = 0 AND state != 'ended' ORDER BY n",
    )?;
    let ids = stmt
        .query_map([parent], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

pub fn remove(conn: &Connection, id: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM terminals WHERE id = ?1", [id])?;
    Ok(())
}
