//! Mail that starts a turn of a run's agent. A run's agent gets a new
//! session each phase, so it is addressed as `run:<id>` through all of
//! them, and mail to any of its sessions is its mail too. What its wake
//! setting takes (`messages::wake`; a run starts as blocking questions
//! only) reaches it the way its person's words do: between turns it
//! becomes the next turn, mid-turn it comes with the next tool call
//! through Claude Code's hook, otherwise it waits for the turn to end. The
//! turn is worded as mail, never as the run's person, and outside words
//! arrive fenced.
//!
//! A run waiting on an answer it asked for is not woken: the answer
//! resumes it, and the mail is taken up at the end of that turn.

use kernel::Kernel;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use messages::hearing::{Hearing, Turn, hearing};
use messages::wake::{self, Mailed, Wake};
use rusqlite::Connection;

use crate::model::{Adapter, Phase, Run, RunState};
use crate::person::{resume_with, turn};
use crate::runtime::Runner;
use crate::store;

pub const MIGRATIONS: &[Migration] = &[Migration {
    // When mail started a turn of each run, to bound how often it may.
    id: "runner/0003-mail-wakes",
    sql: "CREATE TABLE run_wakes (run TEXT NOT NULL, at_ms INTEGER NOT NULL);
          CREATE INDEX run_wakes_run ON run_wakes (run, at_ms);",
}];

/// The most turns mail starts of one run in an hour. Mail over that waits
/// for the next hour, or for a turn something else starts.
pub const WAKES_PER_HOUR: usize = 12;
const HOUR_MS: i64 = 3_600_000;

/// Whether one more turn may start after `recent` this hour.
pub fn may_start(recent: usize) -> bool {
    recent < WAKES_PER_HOUR
}

/// Every address of a run's agent: the run's own first, then its
/// sessions', newest first.
pub fn addresses(conn: &Connection, operator: &str, run: &str) -> Result<Vec<String>, RpcError> {
    let mut out = vec![format!("run:{run}")];
    out.extend(
        store::sessions_of(conn, run)?
            .into_iter()
            .map(|s| format!("agent:{operator}/{s}")),
    );
    Ok(out)
}

impl messages::Kin for Runner {
    fn aliases(
        &self,
        conn: &Connection,
        session: &sessions::store::Session,
    ) -> Result<Vec<String>, RpcError> {
        let Some((run, phase)) = store::run_of_session(conn, &session.id)? else {
            return Ok(Vec::new());
        };
        if phase.is_review() {
            return Ok(Vec::new()); // a reviewer is not the run's agent
        }
        let all = addresses(conn, &self.sessions.reader.operator, &run)?;
        Ok(all.into_iter().filter(|a| *a != session.address).collect())
    }

    fn run_known(&self, conn: &Connection, run: &str) -> Result<bool, RpcError> {
        Ok(store::get(conn, run)?.is_some_and(|r| turn(&r) != Turn::Ended))
    }
}

/// Whether the run's program hands each tool call to the core first.
fn has_hook(run: &Run) -> bool {
    run.adapter == Adapter::Claude
}

fn recent_wakes(conn: &Connection, run: &str, now_ms: i64) -> Result<usize, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM run_wakes WHERE run = ?1 AND at_ms > ?2",
        (run, now_ms - HOUR_MS),
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// Take the mail waiting for `run` that may wake it, marking it read.
/// `counted` is whether this starts a turn, which the hourly bound counts.
fn take(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    counted: bool,
) -> Result<Vec<Mailed>, RpcError> {
    let operator = &runner.sessions.reader.operator;
    let mailed = kernel.write(|w| {
        let now = kernel::now_ms();
        let mine = addresses(w.conn(), operator, &run.id)?;
        let mailed = wake::due(w.conn(), &mine, Wake::Blocking)?;
        if mailed.is_empty() || (counted && !may_start(recent_wakes(w.conn(), &run.id, now)?)) {
            return Ok(Vec::new());
        }
        wake::heard(w, &mailed)?;
        if counted {
            w.conn().execute(
                "INSERT INTO run_wakes (run, at_ms) VALUES (?1, ?2)",
                (&run.id, now),
            )?;
            w.conn().execute(
                "DELETE FROM run_wakes WHERE at_ms <= ?1",
                [now - 24 * HOUR_MS],
            )?;
        }
        Ok(mailed)
    })?;
    for m in &mailed {
        runner.log(
            kernel,
            &run.id,
            "mail",
            &format!("delivered {} from {}", m.message.id, m.message.from),
        )?;
    }
    Ok(mailed)
}

/// Whether mail may start `run`'s next turn now.
pub fn wakes(run: &Run) -> bool {
    run.state != RunState::Waiting && hearing(turn(run), has_hook(run)) == Hearing::NextTurn
}

/// Resume every run between turns that has mail waiting which may wake it.
pub(crate) fn resume_mailed(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    let runs: Vec<Run> = kernel.read(store::unfinished)?;
    for run in runs.iter().filter(|r| wakes(r)) {
        let mailed = take(runner, kernel, run, true)?;
        if mailed.is_empty() {
            continue;
        }
        let prompt = wake::turn_prompt(&mailed, &kernel::random_hex(4));
        resume_with(runner, kernel, run, prompt, "mail came; resuming the agent")?;
    }
    Ok(())
}

/// The mail the agent mid-turn should hear with its next tool call,
/// marked read; none when it is not mid-turn or has no hook.
pub(crate) fn heard(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    phase: Phase,
) -> Result<Option<String>, RpcError> {
    if phase.is_review() || hearing(turn(run), has_hook(run)) != Hearing::NextToolCall {
        return Ok(None);
    }
    let mailed = take(runner, kernel, run, false)?;
    Ok((!mailed.is_empty()).then(|| wake::heard_text(&mailed, &kernel::random_hex(4))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_starts_at_most_twelve_turns_of_a_run_an_hour() {
        assert!(may_start(0));
        assert!(may_start(WAKES_PER_HOUR - 1));
        assert!(!may_start(WAKES_PER_HOUR));
    }
}
