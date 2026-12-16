//! Which tasks this core's Slack gateway made, and from which channel:
//! kept in the machine database, which nothing but the gateway writes. A
//! task's own fields (`derivedFrom`, its labels) are written by whoever
//! writes the task, so they never say a task came from Slack; this record
//! does (`automation`'s `slack.message` trigger reads it).

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "slack/0001-made",
    sql: "CREATE TABLE slack_made (
              task TEXT PRIMARY KEY,
              project TEXT NOT NULL,
              channel TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
}];

/// Note that the gateway makes `task` in `project` from a post in `channel`.
pub fn record(conn: &Connection, project: &str, task: &str, channel: &str) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO slack_made (task, project, channel, at_ms) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![task, project, channel, kernel::now_ms()],
    )?;
    Ok(())
}

/// The task was not made after all, or was made under another id.
pub fn forget(conn: &Connection, task: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM slack_made WHERE task = ?1", [task])?;
    Ok(())
}

/// The channel this core's gateway made `task` in `project` from, if it
/// made it.
pub fn channel(conn: &Connection, project: &str, task: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT channel FROM slack_made WHERE task = ?1 AND project = ?2",
            [task, project],
            |r| r.get(0),
        )
        .optional()?)
}
