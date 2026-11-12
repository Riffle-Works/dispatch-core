//! What a run writes, recorded back onto its task.
//!
//! A task's declared files are advisory: they tell other Overseers which
//! tasks may conflict when they merge. Nothing is gated, denied or refused
//! for writing outside them. Instead, each path a run writes that its
//! declared files do not cover is added to the run's claim and the task's
//! `writes`, so collision reports stay true.

use kernel::Kernel;
use serde_json::json;

use crate::model::Run;
use crate::runtime::Runner;
use crate::start::{task, writes};

/// Files of `changed` that no entry of `writes` covers. `.dispatch/` is
/// Dispatch's own bookkeeping and never counts.
pub fn uncovered(writes: &[String], changed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in changed {
        if !f.starts_with(".dispatch/") && !crate::policy::covered(writes, f) && !out.contains(f) {
            out.push(f.clone());
        }
    }
    out
}

/// Grow the run's claim and its task's `writes` to cover `paths`, the files
/// it wrote. Best effort: a board that will not take it is logged, never a
/// reason to stop the run. Returns the run as it now is.
pub fn record(runner: &Runner, kernel: &Kernel, run: &Run, paths: &[String]) -> Run {
    let new = uncovered(&run.writes, paths);
    if new.is_empty() {
        return run.clone();
    }
    let mut grown = run.writes.clone();
    grown.extend(new.iter().cloned());
    let claim = runner.op(
        kernel,
        "task.claim",
        json!({ "project": run.project, "id": run.task, "holder": run.id, "writes": grown }),
    );
    let field = task(runner, kernel, &run.project, &run.task).and_then(|t| {
        let mut declared = writes(&t);
        let more = uncovered(&declared, &new);
        if more.is_empty() {
            return Ok(());
        }
        declared.extend(more);
        runner
            .op(
                kernel,
                "task.set",
                json!({ "project": run.project, "id": run.task,
                        "fields": { "writes": declared } }),
            )
            .map(|_| ())
    });
    let failed: Vec<String> = [claim.err(), field.err()]
        .into_iter()
        .flatten()
        .map(|e| format!(" (the board did not take it: {})", e.message))
        .collect();
    let note = format!(
        "also wrote {}; the task now declares it{}",
        new.join(", "),
        failed.concat()
    );
    let _ = runner.log(kernel, &run.id, "system", &note);
    match runner.update(kernel, &run.id, |r| {
        for p in &new {
            if !r.writes.contains(p) {
                r.writes.push(p.clone());
            }
        }
        Ok(())
    }) {
        Ok((run, ())) => run,
        Err(_) => run.clone(),
    }
}
