//! A start the Overseer asks for waits once per task. Asked again as it
//! stands, the one waiting is answered with; changed, it replaces the one
//! waiting, so a yes only ever covers what its person was shown. One whose
//! task got a run or is finished since is closed, and its late yes starts
//! nothing.
//!
//! The gate settles who was first when a person answers as the core closes
//! it: a gate takes one answer, and the core's closing is one
//! (`gate.answer` `withdrawn`).

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kernel::Kernel;
use kernel::methods::Ctx;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::act::{ActParams, Outcome};
use super::act_api::{Settled, record};
use super::names;
use crate::homes::status_model;
use crate::methods::project;
use crate::methods::task::board::Board;

/// The kind of action this is about.
pub const KIND: &str = "dispatch";

/// Held while one start is compared with those waiting and its gate is
/// raised, so two asked at once cannot both find none.
static ASKING: Mutex<()> = Mutex::new(());

pub fn asking() -> MutexGuard<'static, ()> {
    ASKING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A start that waits on its person.
struct Waiting {
    id: String,
    gate: String,
    conversation: Option<String>,
    at_ms: i64,
    p: ActParams,
}

/// Every start whose gate was raised and is not settled, oldest first.
fn waiting(conn: &Connection) -> Result<Vec<Waiting>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, gate, conversation, at_ms, params FROM overseer_actions
         WHERE state = 'queued' AND gate IS NOT NULL ORDER BY n",
    )?;
    let rows = stmt.query_map([], |r| {
        let params: String = r.get(4)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            serde_json::from_str::<ActParams>(&params).ok(),
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, gate, conversation, at_ms, p) = row?;
        if let Some(p) = p.filter(|p| p.kind == KIND) {
            out.push(Waiting {
                id,
                gate,
                conversation,
                at_ms,
                p,
            });
        }
    }
    Ok(out)
}

/// The task a start is on, whatever it was called by, and how it stands.
struct Task {
    project: String,
    id: String,
    key: Option<String>,
    finished: bool,
    holder: Option<String>,
}

fn task(board: &Board, kernel: &Kernel, p: &ActParams) -> Result<Task, RpcError> {
    let ctx = Ctx {
        caller: runner::operator(),
        kernel,
        stream: None,
    };
    let asked_in = kernel.read(|c| project::resolve(c, &p.project))?;
    let view = board.task(&ctx, &asked_in, &p.task)?;
    // A task that moved is followed to the project it is in now.
    let there = kernel.read(|c| project::resolve(c, &view.project))?;
    let model = status_model(Path::new(&there.path))?;
    let holder = board.look(&ctx, &there, |b| {
        Ok(b.claims.get(&view.id).map(|c| c.holder.clone()))
    })?;
    Ok(Task {
        finished: view
            .fields
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| model.is_done(s)),
        project: view.project,
        id: view.id,
        key: view.key,
        holder,
    })
}

/// Why a start on `t` asked at `at_ms` must not start a run any more, if it
/// must not: it would be a second one, or the task is finished.
fn over(conn: &Connection, t: &Task, at_ms: i64) -> Result<Option<&'static str>, RpcError> {
    let runs = runner::store::on_task(conn, &t.project, &t.id, t.key.as_deref())?;
    // One that failed and waits for its usage to reset holds no one up: a
    // start asked since is for another run.
    if runs.iter().any(|r| !r.state.is_over()) {
        return Ok(Some("the task already has a run"));
    }
    if runs.iter().any(|r| r.created_at_ms >= at_ms) {
        return Ok(Some("a run was started on the task after this was asked"));
    }
    if let Some(h) = t.holder.as_deref().filter(|h| h.starts_with("r-"))
        && runner::store::get(conn, h)?.is_none()
    {
        return Ok(Some("a run on another machine has the task"));
    }
    Ok(t.finished.then_some("the task is finished"))
}

/// Whether two starts on one task ask for the same run: the same agent,
/// model, machine and notes. `why` only explains it.
fn same(a: &ActParams, b: &ActParams) -> bool {
    fn told(p: &ActParams) -> Option<&str> {
        p.context
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }
    a.agent.as_deref().unwrap_or("claude") == b.agent.as_deref().unwrap_or("claude")
        && a.model == b.model
        && a.on == b.on
        && told(a) == told(b)
}

const REPEAT: &str = "the same start was already waiting, so this copy is not needed";
const REPLACED: &str = "a newer request for the same task replaced it";

/// Of starts waiting, oldest first, each with its task: which to close so
/// one is left for each task, and why. A repeat goes, and a changed one
/// takes the place of the one before it, as when asked one by one.
fn extra(starts: &[((String, String), &ActParams)]) -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    for (i, (task, p)) in starts.iter().enumerate() {
        let before = (0..i)
            .rev()
            .find(|j| starts[*j].0 == *task && !out.iter().any(|(closed, _)| closed == j));
        match before {
            Some(j) if same(starts[j].1, p) => out.push((i, REPEAT)),
            Some(j) => out.push((j, REPLACED)),
            None => {}
        }
    }
    out
}

/// Record that the core closed action `id`, and why.
fn closed(kernel: &Kernel, id: &str, why: &str, tell: Option<&str>) -> Result<(), RpcError> {
    let outcome = Outcome::said(format!("closed, nothing started: {why}"));
    let settled = Settled {
        state: "closed",
        outcome: &outcome,
        consent: None,
    };
    record(kernel, id, &settled, tell).map(|_| ())
}

/// Close a start nobody answered yet. False when its person answered
/// first: their answer stands.
fn close(kernel: &Kernel, w: &Waiting, why: &str, tell: Option<&str>) -> Result<bool, RpcError> {
    let withdrawn = kernel.call(
        runner::operator(),
        "gate.answer",
        json!({ "gate": w.gate, "choice": "deny", "withdrawn": why }),
    );
    match withdrawn {
        Ok(_) => closed(kernel, &w.id, why, tell).map(|()| true),
        Err(e) if e.kind == ErrorKind::Conflict => Ok(false),
        Err(e) => Err(e),
    }
}

/// The action that stands for a start asked again.
pub struct First {
    pub id: String,
    /// Another conversation asked it, and hears what comes of it.
    pub elsewhere: bool,
}

/// What the Overseer's start comes to, compared with those waiting.
pub enum Asked {
    /// None waits on its task: ask.
    New,
    /// It took the place of one that waited: ask.
    Replaces,
    /// This action waits already, and asks for the same.
    Waits(First),
    /// Its person answered this action, which waited, a moment ago.
    Answered(First),
    /// Its task needs no run; why.
    Over(&'static str),
}

/// Compare the start `p` of `conversation` with those waiting, closing one
/// it replaces. Call it, and raise the gate, holding [`asking`].
pub fn ask(
    board: &Board,
    kernel: &Kernel,
    conversation: Option<&str>,
    p: &ActParams,
) -> Result<Asked, RpcError> {
    let on = task(board, kernel, p)?;
    if let Some(why) = kernel.read(|c| over(c, &on, kernel::now_ms()))? {
        return Ok(Asked::Over(why));
    }
    let mut replaced = false;
    // The newest first: it is what its person was asked last.
    for w in kernel.read(waiting)?.into_iter().rev() {
        let Ok(theirs) = task(board, kernel, &w.p) else {
            continue;
        };
        if (&theirs.project, &theirs.id) != (&on.project, &on.id) {
            continue;
        }
        let elsewhere = w.conversation.as_deref() != conversation;
        let first = First {
            id: w.id.clone(),
            elsewhere,
        };
        let answer = answer_to(kernel, &w.gate)?;
        if let Some(why) = withdrawn(&answer) {
            // Closed by a core that stopped before it recorded so.
            closed(kernel, &w.id, why, None)?;
            continue;
        }
        if !answer.is_null() {
            return Ok(Asked::Answered(first));
        }
        if same(&w.p, p) {
            return Ok(Asked::Waits(first));
        }
        let text = elsewhere.then(|| told(board, kernel, &w.p, REPLACED));
        if !close(kernel, &w, REPLACED, text.as_deref())? {
            return Ok(Asked::Answered(first));
        }
        replaced = true;
    }
    Ok(if replaced {
        Asked::Replaces
    } else {
        Asked::New
    })
}

/// The answer to `gate`, null while it has none.
fn answer_to(kernel: &Kernel, gate: &str) -> Result<Value, RpcError> {
    let got = kernel.call(runner::operator(), "gate.get", json!({ "gate": gate }))?;
    Ok(got["answer"].clone())
}

/// Why the core closed a gate with this `answer`, when it did.
fn withdrawn(answer: &Value) -> Option<&str> {
    answer["data"][messages::withdraw::KEY].as_str()
}

/// A run started on the task of `t` since its person's yes at `at_ms`: the
/// one they approved, when the core stopped before it recorded so.
fn started(conn: &Connection, t: &Task, at_ms: i64) -> Result<Option<String>, RpcError> {
    let runs = runner::store::on_task(conn, &t.project, &t.id, t.key.as_deref())?;
    Ok(runs
        .into_iter()
        .find(|r| r.created_at_ms >= at_ms)
        .map(|r| r.id))
}

/// What the conversation that asked is told of a start closed.
fn told(board: &Board, kernel: &Kernel, p: &ActParams, why: &str) -> String {
    let name = names::task_name(kernel, board, &p.project, &p.task);
    format!("The start you asked for on {name} was closed: {why}. It was not taken.")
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
    let why = match task(board, kernel, p) {
        Ok(t) => {
            if let Some(yes) = answer["createdAtMs"].as_i64()
                && let Some(run) = kernel.read(|c| started(c, &t, yes))?
            {
                return has_run(kernel, id, &run).map(|()| true);
            }
            kernel.read(|c| over(c, &t, w.at_ms))?
        }
        Err(e) if e.kind == ErrorKind::NotFound => Some("the task is gone"),
        // Not readable now: nothing starts until it is known to be right.
        Err(e) => return Err(e),
    };
    let Some(why) = why else { return Ok(false) };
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
        consent: None,
    };
    let tell = format!("The dispatch you asked for is done: {}.", outcome.text);
    record(kernel, id, &settled, Some(&tell)).map(|_| ())
}

/// Close the repeats an older core let pile up, by the rules of [`ask`].
pub fn drop_repeats(board: &Board, kernel: &Kernel) -> Result<(), RpcError> {
    let _asking = asking();
    let all = kernel.read(waiting)?;
    if all.len() < 2 {
        return Ok(());
    }
    let (found, starts): (Vec<&Waiting>, Vec<_>) = all
        .iter()
        .filter_map(|w| {
            let t = task(board, kernel, &w.p).ok()?;
            Some((w, ((t.project, t.id), &w.p)))
        })
        .unzip();
    for (i, why) in extra(&starts) {
        // One that cannot be closed now is tried again on the next round,
        // and holds up no other.
        let _ = close(kernel, found[i], why, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
