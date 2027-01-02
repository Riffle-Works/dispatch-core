//! A run whose task asks for an answer, not a change: a survey, an audit, a
//! question. Its agent records a report, which is kept on the task and in
//! the run's log; such a run finishes its task though it changed no file.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::model::{Phase, Run, RunState};
use crate::runtime::Runner;
use crate::store::Entry;

/// The log entry kind that holds a report.
pub const KIND: &str = "report";

/// The report in what `run.record` was given, or why it is not one.
pub fn text(entry: &Value, phase: Phase) -> Result<&str, RpcError> {
    if phase.is_review() {
        return Err(RpcError::invalid_params(
            "a reviewer records no report: its final message is its verdict",
        ));
    }
    entry["text"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| RpcError::invalid_params("a report needs `text`: the whole answer"))
}

/// Whether `run` finished with its report and nothing to merge.
pub fn finished(run: &Run) -> bool {
    run.state == RunState::Landed && run.reported && run.landed.is_none() && run.pr.is_none()
}

/// The last report in a run's log.
pub fn last(log: &[Entry]) -> Option<String> {
    log.iter()
        .rev()
        .find(|e| e.kind == KIND)
        .map(|e| e.text.clone())
}

/// Keep `text` on the run's task and in its log, and mark the run.
pub(crate) fn record(
    runner: &Runner,
    ctx: &Ctx<'_>,
    run: &Run,
    phase: Phase,
    text: &str,
) -> Result<Value, RpcError> {
    // First: a report the task does not hold must not finish it.
    let kept = ctx.kernel.call(
        ctx.caller,
        "task.comment",
        json!({ "project": run.project, "id": run.task, "text": text }),
    )?;
    runner.log(ctx.kernel, &run.id, KIND, text)?;
    runner.update(ctx.kernel, &run.id, |r| {
        r.reported = true;
        Ok(())
    })?;
    // The answer is what the task asked for: with it, the agent is done.
    crate::turn_end::record(runner, ctx, run, phase, &json!({ "done": true }))?;
    Ok(kept)
}
