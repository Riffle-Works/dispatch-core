//! Resting runs (`ready`, `checks-failed`, `pr-open`) whose task is done or
//! cancelled, say because a person merged the branch by hand: ended the way
//! `run.stop` ends a run. A run whose agent works, or that waits on its
//! person, is never touched.

use std::path::Path;
use std::sync::{Arc, Weak};

use kernel::Kernel;
use kernel::events::Event;
use kernel::rpc::RpcError;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use crate::cleanup::rules::RunNow;
use crate::cleanup::{Cleaned, Target};
use crate::config::RunnerConfig;
use crate::model::{Run, RunState};
use crate::runtime::Runner;
use crate::start::{project, task};
use crate::store;

/// Why a resting run ends when its task is set done.
pub const TASK_DONE: &str = "its task was set done";
/// Why a resting run ends when a clean removed its merged worktree.
pub const CLEANED: &str = "its task is done and its branch merged; its worktree was cleaned";

/// The resting runs of task `id` in `project`.
pub fn resting_of<'a>(runs: &'a [Run], project: &str, id: &str) -> Vec<&'a Run> {
    runs.iter()
        .filter(|r| r.project == project && r.task == id && r.state.is_resting())
        .collect()
}

/// Whether task `id` of `project` has a done or cancelled status.
pub(crate) fn task_done(runner: &Runner, kernel: &Kernel, project_id: &str, id: &str) -> bool {
    let Ok(t) = task(runner, kernel, project_id, id) else {
        return false;
    };
    let status = t["fields"]["status"]
        .as_str()
        .or_else(|| t["status"].as_str())
        .unwrap_or_default();
    project(runner, kernel, project_id)
        .ok()
        .and_then(|p| RunnerConfig::read(Path::new(&p.path)).ok())
        .is_some_and(|c| c.statuses.is_done(status))
}

/// End one run with `why` if it still rests when the change is written.
pub(crate) fn end(runner: &Runner, kernel: &Kernel, id: &str, why: &str) -> Result<Run, RpcError> {
    let run = crate::api::end(runner, kernel, id, why, RunState::is_resting)?;
    let _ = runner.log(kernel, id, "system", &format!("run stopped: {why}"));
    Ok(run)
}

/// End the resting runs of task `id` when its status is done.
fn settle_task(runner: &Runner, kernel: &Kernel, project_id: &str, id: &str) {
    let Ok(runs) = kernel.read(store::list) else {
        return;
    };
    let resting = resting_of(&runs, project_id, id);
    if resting.is_empty() || !task_done(runner, kernel, project_id, id) {
        return;
    }
    for run in resting {
        let _ = end(runner, kernel, &run.id, TASK_DONE);
    }
}

/// End every resting run whose task is done: at start, and after events
/// were missed.
fn settle_all(runner: &Runner, kernel: &Kernel) {
    let Ok(runs) = kernel.read(store::list) else {
        return;
    };
    let mut tasks: Vec<(&str, &str)> = runs
        .iter()
        .filter(|r| r.state.is_resting())
        .map(|r| (r.project.as_str(), r.task.as_str()))
        .collect();
    tasks.sort_unstable();
    tasks.dedup();
    for (p, t) in tasks {
        settle_task(runner, kernel, p, t);
    }
}

/// End the resting runs whose worktree `done` removed: the clean judged
/// their task done and their branch merged.
pub(crate) fn cleaned(runner: &Runner, kernel: &Kernel, targets: &[Target], done: &Cleaned) {
    if done.dry_run {
        return;
    }
    for item in &done.items {
        let removed = item.action == "remove" && item.error.is_none();
        let resting = targets.iter().any(|t| {
            t.run
                .as_ref()
                .is_some_and(|(id, now)| *now == RunNow::Resting && Some(id) == item.run.as_ref())
        });
        if let (true, true, Some(id)) = (removed, resting, &item.run) {
            let _ = end(runner, kernel, id, CLEANED);
        }
    }
}

/// The task whose status an event changed: its project and id.
pub fn status_changed(event: &Event) -> Option<(&str, &str)> {
    if event.kind != "task.changed" || event.data.get("fields")?.get("status").is_none() {
        return None;
    }
    Some((
        event.data.get("project")?.as_str()?,
        event.data.get("id")?.as_str()?,
    ))
}

/// Follow the core's events until the core or the runner is gone, ending
/// resting runs as their tasks are set done, starting a dispatched
/// milestone's next tasks, and marking runs whose agent waits on its
/// person (`held`).
pub(crate) fn work(runner: &Weak<Runner>, mut events: Receiver<Arc<Event>>) {
    if let Some(r) = runner.upgrade()
        && let Ok(kernel) = r.kernel()
    {
        settle_all(&r, &kernel);
        crate::milestone_dispatch::follow_all(&r, &kernel);
    }
    loop {
        let next = events.blocking_recv();
        let Some(r) = runner.upgrade() else { return };
        let Ok(kernel) = r.kernel() else { return };
        match next {
            Ok(event) => {
                if let Some((p, t)) = status_changed(&event) {
                    settle_task(&r, &kernel, p, t);
                    // A run landing sets its task done too, so this starts follow-ons for both.
                    crate::milestone_dispatch::follow(&r, &kernel, p);
                }
                let _ = crate::held::follow(&r, &kernel, &event);
            }
            Err(RecvError::Lagged(_)) => {
                settle_all(&r, &kernel);
                crate::milestone_dispatch::follow_all(&r, &kernel);
            }
            Err(RecvError::Closed) => return,
        }
    }
}
