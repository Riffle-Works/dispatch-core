//! `milestone.dispatch` and `milestone.stop`.

use std::sync::Arc;

use kernel::methods::{MethodTable, Transport, method};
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
                if p.context_from.is_some() && ctx.caller.transport != Transport::InProcess {
                    return Err(RpcError::invalid_params("unknown field `contextFrom`"));
                }
                let launch = Launch {
                    mode: p.mode,
                    context: crate::start::context(p.context.as_deref())?,
                    context_from: p.context_from.unwrap_or_default(),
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
}
