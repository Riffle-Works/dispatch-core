//! What becomes of a queued start: carried out on its person's yes, or
//! closed when its task needs no run any more.

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::Connection;
use serde_json::Value;

use super::super::act::{ActParams, Outcome};
use super::super::act_api::{Settled, record};
use super::super::consent::Consent;
use super::super::names;
use super::{KIND, Task, Waiting, close, closed, is_for, over, task, told, waiting, withdrawn};
use crate::methods::task::board::Board;

/// The run of the start `p` on `t`, when one started since its person's yes
/// at `at_ms`: the core stopped before it recorded so.
fn started(
    conn: &Connection,
    t: &Task,
    p: &ActParams,
    at_ms: i64,
) -> Result<Option<String>, RpcError> {
    let runs = runner::store::on_task(conn, &t.project, &t.id, t.key.as_deref())?;
    Ok(runs
        .into_iter()
        .find(|r| r.created_at_ms >= at_ms && is_for(r, p))
        .map(|r| r.id))
}

/// How a start that waited stands now.
enum Stands {
    /// Its task still waits for a run.
    Yes,
    /// This is the run it asked for.
    Started(String),
    /// It must start nothing any more; why.
    Over(&'static str),
}

/// How the start `w` of `p` stands, approved at `yes` if it was.
fn stands(
    board: &Board,
    kernel: &Kernel,
    p: &ActParams,
    w: &Waiting,
    yes: Option<i64>,
) -> Result<Stands, RpcError> {
    let t = match task(board, kernel, p) {
        Ok(t) => t,
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(Stands::Over("the task is gone")),
        Err(e) => return Err(e),
    };
    kernel.read(|c| {
        if let Some(yes) = yes
            && let Some(run) = started(c, &t, p, yes)?
        {
            return Ok(Stands::Started(run));
        }
        Ok(over(c, &t, w.at_ms)?.map_or(Stands::Yes, Stands::Over))
    })
}

/// Record that approved action `id` started nothing: whether its task still
/// needs a run cannot be read.
fn refused(
    board: &Board,
    kernel: &Kernel,
    id: &str,
    p: &ActParams,
    err: &RpcError,
) -> Result<(), RpcError> {
    let outcome = Outcome::said(
        format!("refused: {} {}", err.message, err.hint)
            .trim()
            .to_owned(),
    );
    let settled = Settled {
        state: "failed",
        outcome: &outcome,
        consent: Some(Consent::Gate),
    };
    let name = names::task_name(kernel, board, &p.project, &p.task);
    let tell = format!(
        "The start you asked for on {name} failed: {}.",
        outcome.text
    );
    record(kernel, id, &settled, Some(&tell)).map(|_| ())
}

/// Settle action `id`, a queued start with this `answer` so far (null when
/// none), when it must start nothing any more. True when it is closed.
pub fn settled(
    board: &Board,
    kernel: &Kernel,
    id: &str,
    p: &ActParams,
    answer: &Value,
) -> Result<bool, RpcError> {
    if p.kind != KIND {
        return Ok(false);
    }
    if let Some(why) = withdrawn(answer) {
        // Closed by a core that stopped before it recorded so.
        return closed(kernel, id, why, None).map(|()| true);
    }
    let answered = !answer.is_null();
    if answered && answer["choice"] != "approve" {
        return Ok(false);
    }
    let Some(w) = kernel.read(waiting)?.into_iter().find(|w| w.id == id) else {
        return Ok(false);
    };
    let why = match stands(board, kernel, p, &w, answer["createdAtMs"].as_i64()) {
        Ok(Stands::Yes) => return Ok(false),
        Ok(Stands::Started(run)) => return has_run(kernel, id, &run).map(|()| true),
        Ok(Stands::Over(why)) => why,
        // Said at once: an approval left waiting could start a run days
        // later, when nobody expects it.
        Err(e) if answered && e.kind != ErrorKind::Unavailable => {
            return refused(board, kernel, id, p, &e).map(|()| true);
        }
        Err(e) => return Err(e),
    };
    let text = told(board, kernel, p, why);
    if answered {
        return closed(kernel, id, why, Some(&text)).map(|()| true);
    }
    close(kernel, &w, why, Some(&text))
}

/// Record that approved action `id` has its run: `run` started since the
/// yes, so nothing more is.
fn has_run(kernel: &Kernel, id: &str, run: &str) -> Result<(), RpcError> {
    let outcome = Outcome {
        text: format!("the task has run {run}, started since the approval"),
        runs: vec![run.to_owned()],
        ..Outcome::default()
    };
    let settled = Settled {
        state: "done",
        outcome: &outcome,
        consent: Some(Consent::Gate),
    };
    let tell = format!("The dispatch you asked for is done: {}.", outcome.text);
    record(kernel, id, &settled, Some(&tell)).map(|_| ())
}
