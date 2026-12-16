//! Where a milestone's dispatch is kept: its launch and state, and each
//! task it holds.

use kernel::Kernel;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

use super::{Launch, Shown};

pub const MIGRATIONS: &[Migration] = &[Migration {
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
              PRIMARY KEY (project, milestone, task)
          );",
}];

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
            "INSERT OR REPLACE INTO milestone_queue (project, milestone, task, state, run)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (project, m, task, state, run),
        )?;
        Ok(())
    })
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
