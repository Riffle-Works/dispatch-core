//! `run.retry`: a failed or interrupted run tried again (an interrupted
//! one's Resume). Its agent's own session resumes
//! with a turn that says to go on where it left off, in the same worktree
//! with its commits; it is not a new run. And, when its person turned it
//! on (`usage.configure`), a run out of usage tried again by itself once
//! when its usage resets.

pub mod settings;

use std::path::Path;
use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::limit::FailureKind;
use crate::model::{Run, RunState, Step, advance};
use crate::runtime::Runner;
use crate::store;

/// Why `run` cannot be tried again, or `None` when it can. `worktree` is
/// whether its worktree is still there.
pub fn refusal(run: &Run, worktree: bool) -> Option<String> {
    let id = &run.id;
    if !matches!(run.state, RunState::Failed | RunState::Interrupted) {
        let state = store::text_of(&serde_json::to_value(run.state).unwrap_or_default());
        return Some(format!(
            "{id} is {state}: only a failed or interrupted run is tried again"
        ));
    }
    if run.pending.is_some() {
        return Some(format!("{id} is still ending; try again in a moment"));
    }
    let out_of_usage = run
        .failure
        .is_some_and(|f| f.kind == FailureKind::UsageLimit);
    let resumable = run.adapter.abilities().resume && run.agent_session.is_some();
    // An interrupted run with no session to resume starts over, in its
    // worktree, with the task again.
    if run.state == RunState::Failed && !out_of_usage && !resumable {
        return Some(format!(
            "{id} failed before its agent had a session to resume: start a new run on the task"
        ));
    }
    if !worktree {
        return Some(format!(
            "{id}'s worktree is gone: start a new run on the task"
        ));
    }
    None
}

/// What the agent is told when its run is tried again.
pub fn prompt(run: &Run) -> String {
    let why = match run.failure.map(|f| f.kind) {
        _ if run.state == RunState::Interrupted => {
            "Dispatch restarted while you worked, and your turn was cut short.".to_owned()
        }
        Some(FailureKind::UsageLimit) => {
            "You stopped because you ran out of usage. It is available again.".to_owned()
        }
        _ => match &run.reason {
            Some(r) => format!("Your last turn failed: {}", crate::text::inline(r)),
            None => "Your last turn failed.".to_owned(),
        },
    };
    format!(
        "# Try again\n\n{why}\n\nContinue where you left off. Your worktree and its commits \
         are as you left them: look at `git status` and `git log` first, then finish the \
         task.\n"
    )
}

/// Whether a run that fails now for want of usage is tried again by itself
/// when it resets: its person turned that on, and it was not already.
pub(crate) fn at_reset_wanted(kernel: &Kernel, run: &str) -> Result<bool, RpcError> {
    kernel.read(|c| Ok(settings::read(c)?.retry_at_reset && !store::spec(c, run)?.retried_at_reset))
}

/// Who tries a run again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Person,
    /// The core, once its usage reset.
    Reset,
}

/// Try a failed run again: take its task back and resume its agent.
fn retry(runner: &Runner, kernel: &Kernel, id: &str, by: By) -> Result<Run, RpcError> {
    let run = kernel.read(|c| store::find(c, id))?;
    let there = Path::new(&run.worktree.path).is_dir();
    if let Some(why) = refusal(&run, there) {
        return Err(RpcError::new(ErrorKind::Conflict, why)
            .hint("`run.start` starts a new run on the task."));
    }
    runner
        .op(
            kernel,
            "task.claim",
            json!({ "project": run.project, "id": run.task, "holder": run.id, "writes": run.writes }),
        )
        .map_err(|e| {
            RpcError::new(
                ErrorKind::Conflict,
                format!("{} cannot take its task back: {}", run.id, e.message),
            )
        })?;
    crate::pipeline::set_resume_prompt(kernel, &run, &prompt(&run))?;
    kernel.write(|w| {
        let mut spec = store::spec(w.conn(), &run.id)?;
        spec.retried_at_reset = by == By::Reset;
        store::save_spec(w.conn(), &run.id, &spec)
    })?;
    let (run, ()) = runner.update(kernel, &run.id, |r| {
        let (state, action) = advance(r, &Step::Retried);
        r.state = state;
        r.pending = Some(action);
        r.failure = None;
        r.completion.get_or_insert_default().outside();
        r.reason = None;
        Ok(())
    })?;
    let who = match by {
        By::Person => "tried again",
        By::Reset => "tried again by itself: its usage reset",
    };
    runner.log(
        kernel,
        &run.id,
        "system",
        &format!("{who}; resuming the agent"),
    )?;
    runner.poke();
    Ok(run)
}

/// Whether `run` failed for want of usage that has reset by `now_ms`, and
/// is to be tried again by itself.
pub fn reset(run: &Run, now_ms: i64) -> bool {
    run.state == RunState::Failed
        && run
            .failure
            .and_then(|f| f.retry_at_ms)
            .is_some_and(|at| at <= now_ms)
}

/// Try again, once, each failed run whose usage reset and whose person
/// asked for that. Each failure is its own: one that cannot be tried
/// again says why in its log and is not tried again.
pub(crate) fn at_reset(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let due: Vec<Run> = kernel
        .read(store::unfinished)?
        .into_iter()
        .filter(|r| reset(r, now))
        .collect();
    if due.is_empty() || !kernel.read(settings::read)?.retry_at_reset {
        return Ok(());
    }
    for run in due {
        if let Err(err) = retry(runner, kernel, &run.id, By::Reset) {
            runner.update(kernel, &run.id, |r| {
                if let Some(f) = &mut r.failure {
                    f.retry_at_ms = None;
                }
                Ok(())
            })?;
            runner.log(
                kernel,
                &run.id,
                "error",
                &format!("not tried again by itself: {}", err.message),
            )?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RetryParams {
    /// The run's id.
    run: String,
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.retry",
            "Try a failed run again: its agent's own session resumes with a turn that \
             says to go on where it left off, in the same worktree with its commits. Not a \
             new run. For a run whose agent ran out of usage (`failure.kind` \
             `usage-limit`), any failed run whose agent's session can resume, and an \
             `interrupted` run (the core restarted and could not resume it): this is its \
             Resume. Refused for a run that did not fail (stopped, landed, still working) \
             and when another run holds its task now.",
            move |ctx, p: RetryParams| retry(&r, ctx.kernel, &p.run, By::Person),
        )
        .positional(&["run"]),
    );
    settings::register(table);
}
