//! Deciding and starting: what a dispatch starts now, what follows, and
//! stopping it.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::store::{put, queue, set_launch, set_state, stored, unfinished};
use super::{Dispatched, Entry, Kid, Launch, Step, blockers, order, stale, step, waves};
use crate::config::RunnerConfig;
use crate::model::Run;
use crate::runtime::Runner;
use crate::start::{StartParams, text};

// One dispatch decides at a time, so two never start the same task.
static DECIDING: Mutex<()> = Mutex::new(());

fn deciding() -> MutexGuard<'static, ()> {
    DECIDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The milestone's children as a dispatch weighs them.
pub fn kids(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    m: &str,
    config: &RunnerConfig,
) -> Result<Vec<Kid>, RpcError> {
    let listed = crate::milestone::children(runner, kernel, project, m)?;
    let runs = kernel.read(crate::store::list)?;
    let done = |t: &Value| config.statuses.is_done(text(t, "status"));
    // A blocker outside the milestone is read; one that is gone holds nothing.
    let blocker_done = |id: &str| match listed.iter().find(|c| c["id"] == id) {
        Some(c) => done(c),
        None => crate::start::task(runner, kernel, project, id).map_or(true, |t| done(&t)),
    };
    Ok(listed
        .iter()
        .zip(waves(&listed))
        .map(|(c, wave)| {
            let id = c["id"].as_str().unwrap_or_default().to_owned();
            let live = live_run(&runs, project, &id);
            Kid {
                key: c["key"].as_str().unwrap_or(&id).to_owned(),
                title: text(c, "title").to_owned(),
                wave,
                done: done(c),
                ready: blockers(c).into_iter().all(blocker_done),
                live,
                updated: c["fields"]["updated"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                id,
            }
        })
        .collect())
}

fn live_run(runs: &[Run], project: &str, task: &str) -> Option<String> {
    runs.iter()
        .rev()
        .find(|r| r.project == project && r.task == task && !r.state.is_over())
        .map(|r| r.id.clone())
}

fn config_of(runner: &Runner, kernel: &Kernel, project: &str) -> Result<RunnerConfig, RpcError> {
    let p = crate::start::project(runner, kernel, project)?;
    RunnerConfig::read(Path::new(&p.path))
}

/// Start a run on one child of `m`; its id, or why it did not start.
fn start_one(
    runner: &Runner,
    kernel: &Kernel,
    (project, m): (&str, &str),
    task: &str,
    l: &Launch,
) -> Result<String, String> {
    // Unqueued before its run exists, so no reader sees both.
    put(kernel, project, m, task, "started", None).map_err(|e| e.message)?;
    let p = StartParams {
        project: project.to_owned(),
        task: task.to_owned(),
        agent: None,
        program: None,
        mode: l.mode,
        max_usd: None,
        max_turns: None,
        model: None,
        env: None,
        context: l.context.clone(),
        context_from: Some(l.context_from),
        wait: false,
        on: None,
    };
    crate::start::start(runner, kernel, p)
        .map(|r| r.id)
        .map_err(|e| e.message)
}

/// Dispatch a milestone: start what is ready, queue the rest.
pub fn dispatch(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    m: &str,
    launch: &Launch,
    only: Option<&[String]>,
) -> Result<Dispatched, RpcError> {
    let _one = deciding();
    let config = config_of(runner, kernel, project)?;
    let task = crate::start::task(runner, kernel, project, m)?;
    if task["fields"]["kind"] != "milestone" {
        return Err(RpcError::invalid_params(format!("{m} is not a milestone")));
    }
    let mut kids = kids(runner, kernel, project, m, &config)?;
    if let Some(only) = only {
        if let Some(stray) = only.iter().find(|t| !kids.iter().any(|k| &k.id == *t)) {
            return Err(RpcError::invalid_params(format!(
                "{stray} is not a task of milestone {m}"
            )));
        }
        // The rest are left out: never queued, never started.
        kids.retain(|k| only.contains(&k.id));
    }
    if kids.iter().all(|k| k.done) {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("milestone {m} has no open task to dispatch"),
        ));
    }
    let raw = serde_json::to_string(launch).unwrap_or_default();
    kernel.write(|w| {
        w.conn().execute(
            "DELETE FROM milestone_queue WHERE project = ?1 AND milestone = ?2",
            [project, m],
        )?;
        w.conn().execute(
            "INSERT OR REPLACE INTO milestone_dispatches (project, milestone, launch, state, at_ms)
             VALUES (?1, ?2, ?3, 'running', ?4)",
            (project, m, &raw, kernel::now_ms()),
        )?;
        Ok(())
    })?;
    let mut out = Dispatched {
        milestone: m.to_owned(),
        ..Dispatched::default()
    };
    for i in order(&kids) {
        let k = &kids[i];
        match step(k) {
            Step::Done => {}
            Step::Skip => {
                put(kernel, project, m, &k.id, "skipped", k.live.as_deref())?;
                out.skipped.push(Entry::of(k, k.live.clone(), None));
            }
            Step::Wait => {
                put(kernel, project, m, &k.id, "queued", None)?;
                out.queued.push(Entry::of(k, None, None));
            }
            Step::Start if stale(k, launch.approved.as_ref()) => {
                hold(runner, kernel, (project, m), k)?;
                out.queued.push(Entry::of(k, None, Some(CHANGED.into())));
            }
            Step::Start => match start_one(runner, kernel, (project, m), &k.id, launch) {
                Ok(run) => {
                    put(kernel, project, m, &k.id, "started", Some(&run))?;
                    out.started.push(Entry::of(k, Some(run), None));
                }
                Err(why) => {
                    put(kernel, project, m, &k.id, "failed", None)?;
                    out.failed.push(Entry::of(k, None, Some(why)));
                }
            },
        }
    }
    let said = format!(
        "Dispatched this milestone: {} started, {} queued to follow as their blockers are done, \
         {} already running.",
        out.started.len(),
        out.queued.len(),
        out.skipped.len()
    );
    let _ = runner.op(
        kernel,
        "task.comment",
        json!({ "project": project, "id": m, "text": said }),
    );
    Ok(out)
}

/// Start the queued children whose blockers are now done; mark the
/// dispatch done once every child is.
pub fn advance(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    m: &str,
) -> Result<Vec<String>, RpcError> {
    let _one = deciding();
    let Some((launch, state, _)) = kernel.read(|c| stored(c, project, m))? else {
        return Ok(Vec::new());
    };
    if state != "running" {
        return Ok(Vec::new());
    }
    let config = config_of(runner, kernel, project)?;
    let kids = kids(runner, kernel, project, m, &config)?;
    let queued: Vec<String> = kernel
        .read(|c| queue(c, project, m))?
        .into_iter()
        .filter(|(_, s, _)| s == "queued")
        .map(|(t, _, _)| t)
        .collect();
    let mut started = Vec::new();
    for i in order(&kids) {
        let k = &kids[i];
        if !queued.contains(&k.id) {
            continue;
        }
        match step(k) {
            Step::Wait => {}
            Step::Done => put(kernel, project, m, &k.id, "done", None)?,
            Step::Skip => put(kernel, project, m, &k.id, "skipped", k.live.as_deref())?,
            Step::Start if stale(k, launch.approved.as_ref()) => {
                hold(runner, kernel, (project, m), k)?;
            }
            Step::Start => match start_one(runner, kernel, (project, m), &k.id, &launch) {
                Ok(run) => {
                    put(kernel, project, m, &k.id, "started", Some(&run))?;
                    started.push(run);
                }
                Err(why) => {
                    put(kernel, project, m, &k.id, "failed", None)?;
                    let said = format!("{} did not start: {why}", k.key);
                    let _ = runner.op(
                        kernel,
                        "task.comment",
                        json!({ "project": project, "id": m, "text": said }),
                    );
                }
            },
        }
    }
    if kids.iter().all(|k| k.done) {
        set_state(kernel, project, m, "done")?;
    }
    Ok(started)
}

/// Stop a dispatch: its live runs end and its queued tasks no longer
/// follow. Answers the runs stopped and the tasks unqueued.
pub fn stop(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    m: &str,
) -> Result<(Vec<String>, Vec<String>), RpcError> {
    let _one = deciding();
    if kernel.read(|c| stored(c, project, m))?.is_none() {
        return Err(RpcError::not_found(format!(
            "milestone {m} was not dispatched"
        )));
    }
    set_state(kernel, project, m, "stopped")?;
    let rows = kernel.read(|c| queue(c, project, m))?;
    let runs = kernel.read(crate::store::list)?;
    let mut stopped = Vec::new();
    let mut unqueued = Vec::new();
    for (task, state, run) in rows {
        match (state.as_str(), run) {
            ("queued", _) => {
                put(kernel, project, m, &task, "stopped", None)?;
                unqueued.push(task);
            }
            ("started", Some(run)) => {
                let live = runs.iter().any(|r| r.id == run && !r.state.is_over());
                if live && crate::api::stop(runner, kernel, &run).is_ok() {
                    stopped.push(run);
                }
            }
            _ => {}
        }
    }
    Ok((stopped, unqueued))
}

/// Why a task approved through the Overseer waits on its person again.
pub const CHANGED: &str = "changed since you approved; it waits for you to approve it again";

/// Hold a task that changed since its person approved it: it waits on them
/// in Needs you (`milestone.approveTask`).
fn hold(
    runner: &Runner,
    kernel: &Kernel,
    (project, m): (&str, &str),
    k: &Kid,
) -> Result<(), RpcError> {
    put(kernel, project, m, &k.id, "changed", None)?;
    let said = format!("{} {CHANGED}.", k.key);
    let _ = runner.op(
        kernel,
        "task.comment",
        json!({ "project": project, "id": m, "text": said }),
    );
    Ok(())
}

/// The person's answer for a held task: `approve` queues it as it is now,
/// `skip` leaves it out. Answers the runs started by approving.
pub fn approve_task(
    runner: &Runner,
    kernel: &Kernel,
    (project, m): (&str, &str),
    task: &str,
    choice: &str,
) -> Result<Vec<String>, RpcError> {
    {
        let _one = deciding();
        let held = kernel
            .read(|c| queue(c, project, m))?
            .into_iter()
            .any(|(t, s, _)| t == task && s == "changed");
        let Some((mut launch, state, _)) = kernel.read(|c| stored(c, project, m))? else {
            return Err(RpcError::not_found(format!(
                "milestone {m} was not dispatched"
            )));
        };
        if !held || state != "running" {
            return Err(RpcError::not_found(format!(
                "{task} does not wait on you in milestone {m}'s dispatch"
            )));
        }
        match choice {
            "approve" => {
                let now = crate::start::task(runner, kernel, project, task)?;
                let updated = now["fields"]["updated"].as_str().unwrap_or_default();
                launch
                    .approved
                    .get_or_insert_with(Default::default)
                    .insert(task.to_owned(), updated.to_owned());
                set_launch(kernel, project, m, &launch)?;
                put(kernel, project, m, task, "queued", None)?;
            }
            "skip" => put(kernel, project, m, task, "skipped", None)?,
            other => {
                return Err(RpcError::invalid_params(format!(
                    "`{other}` is not a choice: `approve` or `skip`"
                )));
            }
        }
    }
    advance(runner, kernel, project, m)
}

/// A task's status changed: advance the running dispatches of its project,
/// since a blocker may sit outside the milestone it unblocks.
pub(crate) fn follow(runner: &Runner, kernel: &Kernel, project: &str) {
    for (p, m) in unfinished(kernel) {
        if p == project {
            let _ = advance(runner, kernel, &p, &m);
        }
    }
}

/// Advance every running dispatch: at start, and after events were missed.
pub(crate) fn follow_all(runner: &Runner, kernel: &Kernel) {
    for (p, m) in unfinished(kernel) {
        let _ = advance(runner, kernel, &p, &m);
    }
}
