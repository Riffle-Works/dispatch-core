//! `milestone.dispatch` and `milestone.stop`.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Access, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::milestone_dispatch::{self as md, Launch};
use crate::model::{ContextFrom, Mode};
use crate::runtime::Runner;
use crate::start::{project, terminals_blocking};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DispatchParams {
    /// The project: its id, name or folder.
    project: String,
    /// The milestone's task id.
    milestone: String,
    /// Extra instructions for every run, added to each opening prompt.
    context: Option<String>,
    /// Who answers each run's tool calls, as `run.start` takes it.
    mode: Option<Mode>,
    /// Only these of its tasks; the others are left alone, never queued.
    tasks: Option<Vec<String>>,
    /// Who gave `context`. Only in-process callers (the Overseer's actions)
    /// may set it; over any transport it is the person.
    #[serde(default)]
    #[schemars(skip)]
    context_from: Option<ContextFrom>,
    /// Each task's `updated` stamp as its person approved it, through the
    /// Overseer. In-process callers only, as `contextFrom`.
    #[serde(default)]
    #[schemars(skip)]
    approved: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ApproveParams {
    project: String,
    /// The milestone's task id.
    milestone: String,
    /// The task held because it changed since its person approved it.
    task: String,
    /// `approve` (start the version you were shown, once its blockers are
    /// done) or `skip` (leave it out of the dispatch).
    choice: String,
    /// The version you approve: the `updated` stamp you were shown. Left
    /// out, the version shown. If the task changed since, nothing starts
    /// and it waits on you again as it is now.
    #[serde(default)]
    updated: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Approved {
    task: String,
    choice: String,
    /// The runs it started.
    runs: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StopParams {
    project: String,
    /// The milestone's task id.
    milestone: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Stopped {
    milestone: String,
    /// The runs it stopped.
    runs: Vec<String>,
    /// The tasks that were queued and no longer follow.
    unqueued: Vec<String>,
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    table.add_migrations(md::MIGRATIONS);
    let r = runner.clone();
    table.add(
        method(
            "milestone.dispatch",
            "Dispatch a whole milestone: start a run on every open task whose blockers are \
             done, and queue the rest.\n\nEach queued task starts on its own once its \
             blockers are done (their runs landed, or a person set them done), wave by \
             wave, until the milestone is done. Tasks with a live run are left alone. A busy \
             machine holds starts as `run.start` does. Dispatching again requeues every open \
             task without a live run.",
            move |ctx, p: DispatchParams| {
                if ctx.caller.transport != Transport::InProcess {
                    if p.context_from.is_some() {
                        return Err(RpcError::invalid_params("unknown field `contextFrom`"));
                    }
                    if p.approved.is_some() {
                        return Err(RpcError::invalid_params("unknown field `approved`"));
                    }
                }
                let launch = Launch {
                    mode: p.mode,
                    context: crate::start::context(p.context.as_deref())?,
                    context_from: p.context_from.unwrap_or_default(),
                    approved: p.approved,
                };
                let project = project(&r, ctx.kernel, &p.project)?;
                terminals_blocking(|| {
                    md::dispatch(
                        &r,
                        ctx.kernel,
                        &project.id,
                        &p.milestone,
                        &launch,
                        p.tasks.as_deref(),
                    )
                })
            },
        )
        .positional(&["milestone"])
        .cli_fills(&["project"]),
    );
    let r = runner.clone();
    table.add(
        method(
            "milestone.stop",
            "Stop a milestone's dispatch: end the live runs it started, and drop the tasks \
             still queued so they do not start.",
            move |ctx, p: StopParams| {
                let project = project(&r, ctx.kernel, &p.project)?;
                let (runs, unqueued) =
                    terminals_blocking(|| md::stop(&r, ctx.kernel, &project.id, &p.milestone))?;
                Ok(Stopped {
                    milestone: p.milestone,
                    runs,
                    unqueued,
                })
            },
        )
        .positional(&["milestone"])
        .cli_fills(&["project"]),
    );
    let r = runner.clone();
    table.add(
        method(
            "milestone.approveTask",
            "Answer for a task of a dispatched milestone that changed since you approved the \
             dispatch through the Overseer: `approve` starts the version you were shown once \
             its blockers are done; `skip` leaves it out. A task changed again waits on you \
             again.",
            move |ctx, p: ApproveParams| {
                let project = project(&r, ctx.kernel, &p.project)?;
                let runs = terminals_blocking(|| {
                    md::approve_task(
                        &r,
                        ctx.kernel,
                        (&project.id, &p.milestone),
                        &p.task,
                        &p.choice,
                        p.updated.as_deref(),
                    )
                })?;
                Ok(Approved {
                    task: p.task,
                    choice: p.choice,
                    runs,
                })
            },
        )
        .positional(&["milestone", "task", "choice"])
        .cli_fills(&["project"])
        .access(Access::Decide),
    );
}
