//! Which tasks this core's Slack gateway made, and from which message: kept
//! in the machine database, which nothing but the gateway writes. A task's
//! own fields (`derivedFrom`, its labels) are written by whoever writes the
//! task, so they never say a task came from Slack; this record does
//! (`automation`'s `slack.message` trigger reads it, and so does the reply
//! a message's thread gets).

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::Serialize;

use super::intake::{Posted, after};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "slack/0001-made",
    sql: "CREATE TABLE slack_made (
              task TEXT PRIMARY KEY,
              project TEXT NOT NULL,
              channel TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
}];

/// The messages themselves and what became of their replies, and the last
/// message of each channel handled. Made when first needed and not a
/// migration, so an older core still opens the database: it looks at
/// neither table, and nothing else depends on them.
///
/// `state` is `waiting` (for its fix to merge), `sending`, `sent`, `off`
/// (it merged while replies were off) or `failed`.
const TABLES: &str = "CREATE TABLE IF NOT EXISTS slack_posts (
    task TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    channel TEXT NOT NULL,
    ts TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'waiting',
    tries INTEGER NOT NULL DEFAULT 0,
    next_ms INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    at_ms INTEGER NOT NULL,
    UNIQUE (channel, ts)
);
CREATE TABLE IF NOT EXISTS slack_seen (channel TEXT PRIMARY KEY, ts TEXT NOT NULL);";

/// Make the tables when they are not there yet.
pub fn ready(conn: &Connection) -> Result<(), RpcError> {
    Ok(conn.execute_batch(TABLES)?)
}

/// Note that the gateway makes `task` in `project` from `posted`.
pub fn record(
    conn: &Connection,
    project: &str,
    task: &str,
    posted: &Posted,
) -> Result<(), RpcError> {
    ready(conn)?;
    let now = kernel::now_ms();
    conn.execute(
        "INSERT OR REPLACE INTO slack_made (task, project, channel, at_ms) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![task, project, posted.channel, now],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO slack_posts (task, project, channel, ts, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![task, project, posted.channel, posted.ts, now],
    )?;
    Ok(())
}

/// The task was not made after all, or was made under another id.
pub fn forget(conn: &Connection, task: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM slack_made WHERE task = ?1", [task])?;
    conn.execute("DELETE FROM slack_posts WHERE task = ?1", [task])?;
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

/// Whether a task was made from this message, wherever that task is now: a
/// message whose task was deleted is not filed again.
pub fn taken(conn: &Connection, posted: &Posted) -> Result<bool, RpcError> {
    ready(conn)?;
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM slack_posts WHERE channel = ?1 AND ts = ?2)",
        [&posted.channel, &posted.ts],
        |r| r.get(0),
    )?)
}

/// The last message of `channel` handled.
pub fn seen(conn: &Connection, channel: &str) -> Result<Option<String>, RpcError> {
    ready(conn)?;
    Ok(conn
        .query_row(
            "SELECT ts FROM slack_seen WHERE channel = ?1",
            [channel],
            |r| r.get(0),
        )
        .optional()?)
}

/// Note that every message of `channel` up to `ts` is handled. Never back.
pub fn see(conn: &Connection, channel: &str, ts: &str) -> Result<(), RpcError> {
    if seen(conn, channel)?.is_some_and(|had| !after(ts, &had)) {
        return Ok(());
    }
    conn.execute(
        "INSERT OR REPLACE INTO slack_seen (channel, ts) VALUES (?1, ?2)",
        [channel, ts],
    )?;
    Ok(())
}

/// Forget where the channels not in `kept` were read up to: one added
/// again later starts from then, not from where it was left.
pub fn unsee_others(conn: &Connection, kept: &[String]) -> Result<(), RpcError> {
    ready(conn)?;
    let had: Vec<String> = conn
        .prepare("SELECT channel FROM slack_seen")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for channel in had.iter().filter(|c| !kept.contains(c)) {
        conn.execute("DELETE FROM slack_seen WHERE channel = ?1", [channel])?;
    }
    Ok(())
}

/// A message whose thread has not heard yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub task: String,
    pub project: String,
    pub channel: String,
    pub ts: String,
    pub tries: u32,
}

/// The messages to look at now.
pub fn waiting(conn: &Connection, now: i64) -> Result<Vec<Waiting>, RpcError> {
    ready(conn)?;
    let mut stmt = conn.prepare(
        "SELECT task, project, channel, ts, tries FROM slack_posts
         WHERE state = 'waiting' AND next_ms <= ?1 ORDER BY at_ms",
    )?;
    let rows = stmt.query_map([now], |r| {
        Ok(Waiting {
            task: r.get(0)?,
            project: r.get(1)?,
            channel: r.get(2)?,
            ts: r.get(3)?,
            tries: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Where a reply stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stands {
    Sending,
    Sent,
    Off,
    Failed(String),
    /// Not said yet; look again at this time.
    Again(i64, String),
}

pub fn stands(conn: &Connection, task: &str, how: &Stands) -> Result<(), RpcError> {
    let (state, next, error) = match how {
        Stands::Sending => ("sending", 0, None),
        Stands::Sent => ("sent", 0, None),
        Stands::Off => ("off", 0, None),
        Stands::Failed(why) => ("failed", 0, Some(why)),
        Stands::Again(at, why) => ("waiting", *at, Some(why)),
    };
    conn.execute(
        "UPDATE slack_posts SET state = ?2, next_ms = ?3, error = ?4, at_ms = ?5,
                tries = tries + (?2 = 'sending')
         WHERE task = ?1",
        rusqlite::params![task, state, next, error, kernel::now_ms()],
    )?;
    Ok(())
}

/// Nothing merged yet: look at this message again from `at` on.
pub fn look_again(conn: &Connection, task: &str, at: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE slack_posts SET next_ms = ?2 WHERE task = ?1",
        rusqlite::params![task, at],
    )?;
    Ok(())
}

/// A reply the last core was posting as it stopped: nothing says whether
/// it got there, and twice is worse than not at all.
pub fn give_up_unfinished(conn: &Connection) -> Result<(), RpcError> {
    ready(conn)?;
    conn.execute(
        "UPDATE slack_posts SET state = 'failed',
                error = 'Dispatch stopped while posting it, so it may not have arrived'
         WHERE state = 'sending'",
        [],
    )?;
    Ok(())
}

/// A reply as `slack.status` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    /// The task whose fix merged.
    pub task: String,
    pub project: String,
    /// The channel's Slack id.
    pub channel: String,
    /// `sent`, `failed`, or `waiting` when Slack could not take it yet.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub at_ms: i64,
}

/// The latest replies, newest first.
pub fn replies(conn: &Connection, limit: u32) -> Result<Vec<Reply>, RpcError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'slack_posts')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT task, project, channel, state, error, at_ms FROM slack_posts
         WHERE state IN ('sent', 'failed') OR error IS NOT NULL
         ORDER BY at_ms DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok(Reply {
            task: r.get(0)?,
            project: r.get(1)?,
            channel: r.get(2)?,
            state: r.get(3)?,
            error: r.get(4)?,
            at_ms: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
