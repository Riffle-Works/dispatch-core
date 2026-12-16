//! Where a milestone's dispatch is kept: its launch and state, and each
//! task it holds.

use kernel::Kernel;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

use super::{Launch, Seen, Shown};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "runner/0008-milestone-dispatch",
        sql: "CREATE TABLE milestone_dispatches (
              project TEXT NOT NULL,
              milestone TEXT NOT NULL,
              launch TEXT NOT NULL,
              state TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, milestone)
          );
          CREATE TABLE milestone_queue (
              project TEXT NOT NULL,
              milestone TEXT NOT NULL,
              task TEXT NOT NULL,
              state TEXT NOT NULL,
              run TEXT,
              at_ms INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY (project, milestone, task)
          );",
    },
    Migration {
        id: "runner/0009-milestone-held-seen",
        sql: "ALTER TABLE milestone_queue ADD COLUMN seen TEXT;",
    },
];

/// A milestone's dispatch: its launch and state.
pub(super) fn stored(
    conn: &Connection,
    project: &str,
    m: &str,
) -> Result<Option<(Launch, String, i64)>, RpcError> {
    let row: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT launch, state, at_ms FROM milestone_dispatches WHERE project = ?1 AND milestone = ?2",
            [project, m],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.map(|(l, s, at)| (serde_json::from_str(&l).unwrap_or_default(), s, at)))
}

/// The tasks a dispatch holds and their state, with the run it started.
pub fn queue(
    conn: &Connection,
    project: &str,
    m: &str,
) -> Result<Vec<(String, String, Option<String>)>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT task, state, run FROM milestone_queue WHERE project = ?1 AND milestone = ?2",
    )?;
    let rows = stmt.query_map([project, m], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(super) fn put(
    kernel: &Kernel,
    project: &str,
    m: &str,
    task: &str,
    state: &str,
    run: Option<&str>,
) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO milestone_queue (project, milestone, task, state, run, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (project, m, task, state, run, kernel::now_ms()),
        )?;
        Ok(())
    })
}

/// Hold a task, keeping the version its person is shown.
pub(super) fn put_held(
    kernel: &Kernel,
    project: &str,
    m: &str,
    task: &str,
    seen: &Seen,
) -> Result<(), RpcError> {
    let raw = serde_json::to_string(seen).unwrap_or_default();
    kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO milestone_queue (project, milestone, task, state, run, at_ms, seen)
             VALUES (?1, ?2, ?3, 'changed', NULL, ?4, ?5)",
            (project, m, task, kernel::now_ms(), raw),
        )?;
        Ok(())
    })
}

fn seen_of(raw: Option<String>) -> Seen {
    raw.and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default()
}

/// The version of a held task its person is shown; none when it is not held.
pub(super) fn seen(
    conn: &Connection,
    project: &str,
    m: &str,
    task: &str,
) -> Result<Option<Seen>, RpcError> {
    let raw: Option<Option<String>> = conn
        .query_row(
            "SELECT seen FROM milestone_queue
             WHERE project = ?1 AND milestone = ?2 AND task = ?3 AND state = 'changed'",
            [project, m, task],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.map(seen_of))
}

/// Change a dispatch's launch, as `milestone.approveTask` does.
pub(super) fn set_launch(
    kernel: &Kernel,
    project: &str,
    m: &str,
    launch: &Launch,
) -> Result<(), RpcError> {
    let raw = serde_json::to_string(launch).unwrap_or_default();
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE milestone_dispatches SET launch = ?3 WHERE project = ?1 AND milestone = ?2",
            [project, m, &raw],
        )?;
        Ok(())
    })
}

/// A task a running dispatch holds because it changed since its person
/// approved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub project: String,
    pub milestone: String,
    pub task: String,
    pub at_ms: i64,
    /// The version its person is shown, and approves.
    pub seen: Seen,
}

/// Every task held so, oldest first: each waits on its person.
pub fn held(conn: &Connection) -> Result<Vec<Held>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT q.project, q.milestone, q.task, q.at_ms, q.seen FROM milestone_queue q
         JOIN milestone_dispatches d ON d.project = q.project AND d.milestone = q.milestone
         WHERE q.state = 'changed' AND d.state = 'running' ORDER BY q.at_ms",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Held {
            project: r.get(0)?,
            milestone: r.get(1)?,
            task: r.get(2)?,
            at_ms: r.get(3)?,
            seen: seen_of(r.get(4)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(super) fn set_state(
    kernel: &Kernel,
    project: &str,
    m: &str,
    state: &str,
) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE milestone_dispatches SET state = ?3 WHERE project = ?1 AND milestone = ?2",
            [project, m, state],
        )?;
        Ok(())
    })
}

/// The dispatch of milestone `m`, as `milestone.progress` shows it, with
/// the wave running.
pub fn shown(
    kernel: &Kernel,
    project: &str,
    m: &str,
    wave: Option<usize>,
) -> Result<Option<Shown>, RpcError> {
    Ok(kernel
        .read(|c| stored(c, project, m))?
        .map(|(_, state, at_ms)| Shown {
            wave: wave.filter(|_| state == "running"),
            state,
            at_ms,
        }))
}

/// Every dispatch not done: (project, milestone). `advance` skips the
/// stopped ones under its lock, so a stop racing a follow-on wins.
pub(super) fn unfinished(kernel: &Kernel) -> Vec<(String, String)> {
    kernel
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT project, milestone FROM milestone_dispatches WHERE state != 'done'",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .unwrap_or_default()
}
