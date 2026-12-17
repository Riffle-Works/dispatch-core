//! What this core keeps of its automations: each firing, when each
//! schedule last looked, the firings dropped by the rate limit, how far
//! into the event log the triggers have read, and each run's pull request
//! as last seen (to tell opened, commented and merged apart).

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "automation/0001-firings",
    sql: "CREATE TABLE automation_firings (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              project TEXT NOT NULL,
              automation TEXT NOT NULL,
              name TEXT NOT NULL,
              conversation TEXT UNIQUE,
              why TEXT NOT NULL,
              grants TEXT NOT NULL,
              dry INTEGER NOT NULL,
              manual INTEGER NOT NULL,
              state TEXT NOT NULL,
              error TEXT,
              at_ms INTEGER NOT NULL,
              ended_ms INTEGER
          );
          CREATE TABLE automation_clock (
              project TEXT NOT NULL,
              automation TEXT NOT NULL,
              looked_ms INTEGER NOT NULL,
              PRIMARY KEY (project, automation)
          );
          CREATE TABLE automation_drops (
              project TEXT NOT NULL,
              automation TEXT NOT NULL,
              n INTEGER NOT NULL,
              last_ms INTEGER NOT NULL,
              why TEXT NOT NULL,
              PRIMARY KEY (project, automation)
          );
          CREATE TABLE automation_cursor (
              only INTEGER PRIMARY KEY CHECK (only = 1),
              seq INTEGER NOT NULL
          );
          CREATE TABLE automation_prs (
              run TEXT PRIMARY KEY,
              state TEXT NOT NULL,
              feedback_at_ms INTEGER
          );",
}];

const HOUR_MS: i64 = 3_600_000;

/// One firing as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub project: String,
    pub automation: String,
    pub name: String,
    pub conversation: Option<String>,
    pub why: String,
    pub grants: Vec<String>,
    pub dry: bool,
    pub manual: bool,
    /// The task that set it off, which its grants are held to.
    pub task: Option<String>,
    /// `starting`, `running`, `done` or `failed`.
    pub state: String,
    pub error: Option<String>,
    pub at_ms: i64,
    pub ended_ms: Option<i64>,
}

/// The actions whose target is the task they name (`ActParams.task`), and
/// nothing else: the only ones a firing held to a task may take on it.
pub const ON_TASK: &[&str] = &["edit-task", "requeue", "reassign", "split", "dispatch"];

/// What a firing's turn may do, for the Overseer's consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiringOf {
    pub grants: Vec<String>,
    pub dry: bool,
    /// The task that set it off: its grants cover that task alone.
    pub task: Option<String>,
}

impl FiringOf {
    /// Whether the automation grants action `kind` on `task` (empty for
    /// an action on no task); `outside` when that task's text came from
    /// outside (`outside::from_outside`). A firing a task set off is held
    /// to that task: only an action whose target is the task it names
    /// ([`ON_TASK`]) and names that task goes ahead; anything else,
    /// including an action on no task or on a run, asks. A firing no task
    /// set off reads what others wrote with nothing holding it to one
    /// task, so an action on a task whose text came from outside asks.
    pub fn allows(&self, kind: &str, task: &str, outside: bool) -> bool {
        let kind = crate::methods::overseer::automate::canonical(kind);
        if let Some(held) = self.task.as_deref()
            && (task != held || !ON_TASK.contains(&kind))
        {
            return false;
        }
        if self.task.is_none() && !task.is_empty() && outside {
            return false;
        }
        self.grants
            .iter()
            .any(|g| crate::methods::overseer::automate::canonical(g) == kind)
    }
}

const COLUMNS: &str = "id, project, automation, name, conversation, why, grants, dry, manual, \
                       state, error, at_ms, ended_ms, task";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let grants: String = r.get(6)?;
    Ok(Row {
        id: r.get(0)?,
        project: r.get(1)?,
        automation: r.get(2)?,
        name: r.get(3)?,
        conversation: r.get(4)?,
        why: r.get(5)?,
        grants: serde_json::from_str(&grants).unwrap_or_default(),
        dry: r.get(7)?,
        manual: r.get(8)?,
        state: r.get(9)?,
        error: r.get(10)?,
        at_ms: r.get(11)?,
        ended_ms: r.get(12)?,
        task: r.get(13)?,
    })
}

pub fn insert(conn: &Connection, f: &Row) -> Result<(), RpcError> {
    conn.execute(
        &format!("INSERT INTO automation_firings ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"),
        rusqlite::params![
            f.id,
            f.project,
            f.automation,
            f.name,
            f.conversation,
            f.why,
            serde_json::to_string(&f.grants).unwrap_or_default(),
            f.dry,
            f.manual,
            f.state,
            f.error,
            f.at_ms,
            f.ended_ms,
            f.task
        ],
    )?;
    Ok(())
}

/// Move a firing on: to `running`, or over (`done`, `failed`).
pub fn set_state(
    conn: &Connection,
    id: &str,
    state: &str,
    error: Option<&str>,
) -> Result<(), RpcError> {
    let ended = matches!(state, "done" | "failed").then(kernel::now_ms);
    conn.execute(
        "UPDATE automation_firings SET state = ?2, error = coalesce(?3, error),
         ended_ms = coalesce(?4, ended_ms) WHERE id = ?1",
        rusqlite::params![id, state, error, ended],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, id: &str) -> Result<Row, RpcError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM automation_firings WHERE id = ?1"),
        [id],
        row,
    )
    .optional()?
    .ok_or_else(|| RpcError::not_found(format!("no firing `{id}`")))
}

/// The latest firings of `project`, newest first; of one automation when
/// named.
pub fn list(
    conn: &Connection,
    project: &str,
    automation: Option<&str>,
    limit: u32,
) -> Result<Vec<Row>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM automation_firings WHERE project = ?1
         AND (?2 IS NULL OR automation = ?2) ORDER BY n DESC LIMIT ?3"
    ))?;
    let rows = stmt.query_map(rusqlite::params![project, automation, limit], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Firings whose turn may still be going.
pub fn running(conn: &Connection) -> Result<Vec<Row>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM automation_firings WHERE state = 'running' ORDER BY n"
    ))?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The firing whose turn runs in `conversation`, if any.
pub fn firing_of(conn: &Connection, conversation: &str) -> Result<Option<FiringOf>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT grants, dry, task FROM automation_firings WHERE conversation = ?1",
            [conversation],
            |r| {
                let grants: String = r.get(0)?;
                Ok(FiringOf {
                    grants: serde_json::from_str(&grants).unwrap_or_default(),
                    dry: r.get(1)?,
                    task: r.get(2)?,
                })
            },
        )
        .optional()?)
}

/// How busy automations have been: firings of this one and of all in the
/// last hour (dry runs and manual ones not counted), and whether this
/// one's last firing is still going.
pub fn load(
    conn: &Connection,
    project: &str,
    automation: &str,
    now_ms: i64,
) -> Result<super::decide::Load, RpcError> {
    let count = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<usize, RpcError> {
        let n: i64 = conn.query_row(sql, params, |r| r.get(0))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    };
    let since = now_ms - HOUR_MS;
    Ok(super::decide::Load {
        mine_last_hour: count(
            "SELECT count(*) FROM automation_firings WHERE project = ?1 AND automation = ?2
             AND at_ms > ?3 AND dry = 0 AND manual = 0",
            &[&project, &automation, &since],
        )?,
        all_last_hour: count(
            "SELECT count(*) FROM automation_firings WHERE at_ms > ?1 AND dry = 0 AND manual = 0",
            &[&since],
        )?,
        running: count(
            "SELECT count(*) FROM automation_firings WHERE project = ?1 AND automation = ?2
             AND state IN ('starting', 'running')",
            &[&project, &automation],
        )? > 0,
    })
}

/// Count a firing the rate limit dropped, and why.
pub fn dropped(
    conn: &Connection,
    project: &str,
    automation: &str,
    why: &str,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO automation_drops (project, automation, n, last_ms, why) VALUES (?1, ?2, 1, ?3, ?4)
         ON CONFLICT (project, automation) DO UPDATE SET n = n + 1, last_ms = excluded.last_ms,
         why = excluded.why",
        rusqlite::params![project, automation, kernel::now_ms(), why],
    )?;
    Ok(())
}

/// How many firings were dropped, and the latest reason.
pub fn drops(
    conn: &Connection,
    project: &str,
    automation: &str,
) -> Result<(u64, Option<String>), RpcError> {
    Ok(conn
        .query_row(
            "SELECT n, why FROM automation_drops WHERE project = ?1 AND automation = ?2",
            [project, automation],
            |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)),
        )
        .optional()?
        .map_or((0, None), |(n, why)| {
            (u64::try_from(n).unwrap_or(0), Some(why))
        }))
}

/// When the schedule of `automation` last looked; `None` the first time.
pub fn looked(conn: &Connection, project: &str, automation: &str) -> Result<Option<i64>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT looked_ms FROM automation_clock WHERE project = ?1 AND automation = ?2",
            [project, automation],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn set_looked(
    conn: &Connection,
    project: &str,
    automation: &str,
    at_ms: i64,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO automation_clock (project, automation, looked_ms) VALUES (?1, ?2, ?3)",
        rusqlite::params![project, automation, at_ms],
    )?;
    Ok(())
}

/// How far into the event log the triggers have read; `None` at first.
pub fn cursor(conn: &Connection) -> Result<Option<i64>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT seq FROM automation_cursor WHERE only = 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn set_cursor(conn: &Connection, seq: i64) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO automation_cursor (only, seq) VALUES (1, ?1)",
        [seq],
    )?;
    Ok(())
}

/// The last event's seq.
pub fn last_seq(conn: &Connection) -> Result<i64, RpcError> {
    Ok(conn.query_row("SELECT coalesce(max(seq), 0) FROM events", [], |r| r.get(0))?)
}

/// Events after `seq`, oldest first: `(seq, type, data)`.
pub fn events_after(
    conn: &Connection,
    seq: i64,
    limit: i64,
) -> Result<Vec<(i64, String, String)>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT seq, type, data FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
    let rows = stmt.query_map(rusqlite::params![seq, limit], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A run's pull request as last seen.
pub fn pr_seen(conn: &Connection, run: &str) -> Result<Option<super::decide::PrSeen>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT state, feedback_at_ms FROM automation_prs WHERE run = ?1",
            [run],
            |r| {
                Ok(super::decide::PrSeen {
                    state: r.get(0)?,
                    feedback_at_ms: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn set_pr_seen(
    conn: &Connection,
    run: &str,
    seen: &super::decide::PrSeen,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO automation_prs (run, state, feedback_at_ms) VALUES (?1, ?2, ?3)",
        rusqlite::params![run, seen.state, seen.feedback_at_ms],
    )?;
    Ok(())
}
