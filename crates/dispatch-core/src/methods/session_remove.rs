//! `session.remove`: forget a session and its record now, instead of a day
//! after it ended. The Overseer clears stalled and ended sessions with it.
//! A live one needs `force` and is stopped first, the way the app stops it:
//! a run's session through `run.stop`, any other terminal by
//! `terminal.kill`.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::store::{Kind, Session};
use terminals::store::State as TerminalState;

use super::Modules;

/// The modules removing a session touches.
#[derive(Debug)]
struct Parts {
    terminals: Arc<terminals::Terminals>,
    sessions: Arc<sessions::Sessions>,
    runner: Arc<runner::Runner>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    /// The session's id or address, as `session.list` shows it.
    session: String,
    /// Stop it first when it is still live: working, idle, blocked, or a
    /// stalled one whose program still runs. Without it a live session is
    /// refused.
    #[serde(default)]
    force: bool,
}

/// How a live session was stopped before it was removed.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Stopped {
    /// Its run was stopped (`run.stop`) and its task freed.
    Run,
    /// Its terminal's program was killed (`terminal.kill`).
    Terminal,
    /// An agent that joined through the MCP: its program runs outside
    /// Dispatch and is not stopped, only forgotten.
    Forgotten,
}

/// What `session.remove` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RemovedSession {
    /// The session as it stood before it was stopped and removed.
    session: Session,
    /// How it was stopped; absent when it was already over.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped: Option<Stopped>,
    /// The run stopped with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<String>,
}

/// Whether the terminal `id` still runs a program.
fn terminal_live(kernel: &Kernel, id: &str) -> Result<bool, RpcError> {
    let t = kernel.read(|c| terminals::store::get(c, id))?;
    Ok(t.is_some_and(|t| t.state != TerminalState::Ended))
}

/// The live run `session` works for, if any.
fn live_run(kernel: &Kernel, session: &str) -> Result<Option<String>, RpcError> {
    kernel.read(|c| {
        let Some((run, _)) = runner::store::run_of_session(c, session)? else {
            return Ok(None);
        };
        Ok(runner::store::get(c, &run)?
            .filter(|r| !r.state.is_over())
            .map(|r| r.id))
    })
}

/// Refuse the caller's own session: removing it would end the turn asking.
fn not_mine(ctx: &Ctx<'_>, id: &str) -> Result<(), RpcError> {
    let Some(n) = ctx.caller.session_row() else {
        return Ok(());
    };
    let me = ctx.kernel.read(|c| sessions::store::id_of_row(c, n))?;
    if me.as_deref() == Some(id) {
        return Err(RpcError::invalid_params(format!(
            "session `{id}` is the one asking: a session cannot remove itself"
        )));
    }
    Ok(())
}

/// Stop a live session: its run, else its terminal; an MCP agent's program
/// is not the core's to stop.
fn stop(m: &Parts, kernel: &Kernel, s: &Session) -> Result<(Stopped, Option<String>), RpcError> {
    let Some(terminal) = s.terminal.as_deref().filter(|_| s.kind == Kind::Terminal) else {
        return Ok((Stopped::Forgotten, None));
    };
    let run = live_run(kernel, &s.id)?;
    if let Some(run) = &run {
        runner::stop_run(&m.runner, kernel, run)?;
    }
    if terminal_live(kernel, terminal)? {
        m.terminals.kill(kernel, terminal)?;
    }
    if terminal_live(kernel, terminal)? {
        return Err(RpcError::new(
            ErrorKind::Unavailable,
            format!("session `{}` is stopping but has not ended yet", s.id),
        )
        .hint("Try again in a few seconds."));
    }
    let how = if run.is_some() {
        Stopped::Run
    } else {
        Stopped::Terminal
    };
    Ok((how, run))
}

fn remove(m: &Parts, ctx: &Ctx<'_>, p: &RemoveParams) -> Result<RemovedSession, RpcError> {
    let kernel = ctx.kernel;
    let s = kernel.read(|c| m.sessions.reader.find(c, &p.session))?;
    not_mine(ctx, &s.id)?;
    let held = match s.terminal.as_deref() {
        Some(t) if s.kind == Kind::Terminal => terminal_live(kernel, t)?,
        _ => false,
    };
    let over = s.observed.is_some() && !held;
    let (stopped, run) = if over {
        (None, None)
    } else if p.force {
        let (how, run) = stop(m, kernel, &s)?;
        (Some(how), run)
    } else {
        let state = s
            .state
            .map_or_else(|| "live".to_owned(), |st| sessions::store::text(&st));
        return Err(
            RpcError::conflict(format!("session `{}` is still live ({state})", s.id)).hint(
                format!(
                    "Pass `force` to stop it first: `dispatch-core session remove {} --force`.",
                    s.id
                ),
            ),
        );
    };
    kernel.write(|w| m.sessions.forget(w, &s.id))?;
    if let Some(t) = s.terminal.as_deref().filter(|_| s.kind == Kind::Terminal) {
        match m.terminals.remove(kernel, t) {
            Ok(_) => {}
            Err(err) if err.kind == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(RemovedSession {
        session: s,
        stopped,
        run,
    })
}

pub(super) fn register(table: &mut MethodTable, modules: &Modules) {
    let m = Parts {
        terminals: modules.terminals.clone(),
        sessions: modules.sessions.clone(),
        runner: modules.runner.clone(),
    };
    table.add(
        method(
            "session.remove",
            "Remove a session and its record: an ended or stalled one at once.\n\n\
             A live session (working, idle, blocked, or stalled with its program still \
             running) is refused unless `force` is set; then it is stopped first, as the \
             app stops it: a run's session through `run.stop` (its task is freed), any \
             other terminal by `terminal.kill`. An agent that joined through the MCP runs \
             outside Dispatch: it is forgotten, not stopped. A terminal's saved output \
             goes with it. Teammates' sessions are their own core's.",
            move |ctx, p: RemoveParams| remove(&m, ctx, &p),
        )
        .positional(&["session"])
        .access(Access::Overseer),
    );
}
