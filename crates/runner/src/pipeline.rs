//! The pipeline worker: carries each run's pending action out, one at a
//! time. What is pending is stored on the run, so a core that restarts
//! picks up where the last one stopped.
//!
//! After the agent's turn the only automatic step is the checks (with a
//! browser step when the project has a `preview`). A pass runs the
//! security pass on a head it has not read (`security`), then a review
//! when one is wanted, then opens (or updates) the run's pull request; a
//! failure waits on the Overseer and its person.

use std::path::Path;
use std::sync::Weak;

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::config::RunnerConfig;
use crate::merge;
use crate::model::{Action, Check, Phase, Run, RunState, Step, take};
use crate::review;
use crate::runtime::Runner;
use crate::start::{project, task, text};
use crate::store;
use crate::worktree::changed_files;

/// How much of the diff a review prompt carries.
const DIFF_CHARS: usize = 60_000;

/// Run until the runner is gone.
pub fn work(runner: &Weak<Runner>) {
    while let Some(r) = runner.upgrade() {
        r.wait();
        let Ok(kernel) = r.kernel() else { continue };
        // A run whose person answered goes on; one that fails to is tried
        // again on the next wake.
        let _ = crate::asked::resume_answered(&r, &kernel);
        let _ = crate::person::resume_spoken(&r, &kernel);
        let _ = crate::mailed::resume_mailed(&r, &kernel);
        let _ = crate::stall::sweep(&r, &kernel);
        let _ = crate::retry::at_reset(&r, &kernel);
        // A run waiting for room (a check slot, the busy machine) is passed
        // over until the next pass, so it never holds up the rest.
        let mut waiting = std::collections::BTreeSet::new();
        while let Some(run) = next(&kernel, &waiting) {
            let id = run.id.clone();
            let carried = carry_out(&r, &kernel, &run);
            if kernel
                .read(|c| store::find(c, &id))
                .is_ok_and(|now| crate::slots::is_waiting(now.reason.as_deref()))
            {
                waiting.insert(id.clone());
            }
            if let Err(err) = carried {
                let why = format!("the runner could not go on: {}", err.message);
                let _ = r.update(&kernel, &id, |run| {
                    run.state = RunState::Failed;
                    // Over, so its task goes back (releasing never fails,
                    // so this does not come round again).
                    run.pending = Some(Action::Release { why: why.clone() });
                    run.reason = Some(why.clone());
                    Ok(())
                });
                let _ = r.log(&kernel, &id, "error", &why);
            }
        }
    }
}

/// The oldest run with something pending, of those not `waiting`.
fn next(kernel: &Kernel, waiting: &std::collections::BTreeSet<String>) -> Option<Run> {
    kernel
        .read(store::unfinished)
        .ok()?
        .into_iter()
        .find(|r| r.pending.is_some() && !waiting.contains(&r.id))
}

pub(crate) struct Ctx<'a> {
    pub runner: &'a Runner,
    pub kernel: &'a Kernel,
    /// The project's folder.
    pub project: String,
    pub config: RunnerConfig,
}

impl<'a> Ctx<'a> {
    /// The context for work on a run of project `id`.
    pub(crate) fn of(runner: &'a Runner, kernel: &'a Kernel, id: &str) -> Result<Self, RpcError> {
        let project = project(runner, kernel, id)?;
        let config = RunnerConfig::read(Path::new(&project.path))?;
        Ok(Ctx {
            runner,
            kernel,
            project: project.path,
            config,
        })
    }

    pub(crate) fn op(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.runner.op(self.kernel, method, params)
    }

    pub(crate) fn log(&self, run: &str, kind: &str, text: &str) -> Result<(), RpcError> {
        self.runner.log(self.kernel, run, kind, text)
    }

    /// Apply a step's outcome: the new state, and the next pending action.
    pub(crate) fn step(&self, id: &str, step: &Step) -> Result<Run, RpcError> {
        let (run, ()) = self.runner.update(self.kernel, id, |r| {
            take(r, step);
            Ok(())
        })?;
        self.show(&run);
        self.runner.poke();
        Ok(run)
    }

    /// Move the task's status along with the run: in review once its pull
    /// request is open, or once it waits to be merged here.
    pub(crate) fn show(&self, run: &Run) {
        let roles = &self.config.statuses.roles;
        if matches!(run.state, RunState::PrOpen | RunState::Ready) {
            let _ = self.op(
                "task.set",
                json!({ "project": run.project, "id": run.task, "status": roles.review }),
            );
        }
    }

    pub(crate) fn comment(&self, run: &Run, text: &str) {
        let _ = self.op(
            "task.comment",
            json!({ "project": run.project, "id": run.task, "text": text }),
        );
    }

    /// Make a stopped run's task ready for another to take, if its status
    /// still says a run is on it. One a person moved stays where it is.
    fn requeue(&self, run: &Run) {
        let roles = &self.config.statuses.roles;
        let Ok(held) = task(self.runner, self.kernel, &run.project, &run.task) else {
            return;
        };
        let status = text(&held, "status");
        if status == roles.dispatched || status == roles.review {
            let _ = self.op(
                "task.set",
                json!({ "project": run.project, "id": run.task, "status": roles.ready }),
            );
        }
    }

    pub(crate) fn release(&self, run: &Run) {
        let _ = self.op(
            "task.release",
            json!({ "project": run.project, "id": run.task, "holder": run.id }),
        );
    }
}

fn carry_out(runner: &Runner, kernel: &Kernel, run: &Run) -> Result<(), RpcError> {
    let cx = Ctx::of(runner, kernel, &run.project)?;
    let Some(action) = run.pending.clone() else {
        return Ok(());
    };
    // Taken first: an action that fails is not retried forever.
    runner.update(kernel, &run.id, |r| {
        r.pending = None;
        Ok(())
    })?;
    match action {
        Action::Nothing => Ok(()),
        Action::Retired => cx.log(
            &run.id,
            "system",
            "an action from before runs landed through pull requests was dropped",
        ),
        Action::Launch => crate::room::launch(&cx, run),
        Action::Check => check(&cx, run),
        Action::Review => start_review(&cx, run),
        Action::Judge => judge(&cx, run),
        Action::Security => crate::security_pass::start(&cx, run),
        Action::JudgeSecurity => crate::security_pass::judge(&cx, run),
        Action::Preview => crate::browse::start(&cx, run),
        Action::Browse => crate::browse::run(&cx, run),
        Action::Open => crate::landing::open(&cx, run),
        Action::MergeLocal => crate::landing::merge_local(&cx, run),
        Action::Close => crate::landing::close(&cx, run),
        Action::Reopen => crate::landing::reopen(&cx, run),
        Action::Resume => crate::asked::resume(&cx, run),
        Action::Rework => {
            cx.log(&run.id, "system", &format!("fix round {}", run.round))?;
            cx.runner.start_phase(cx.kernel, &run.id, Phase::Fix)?;
            Ok(())
        }
        Action::Release { why } => {
            crate::browse::stop(&cx, run);
            cx.comment(run, &format!("Run {} ended: {why}", run.id));
            // Before the claim goes: a run started next sets its own.
            if run.state == RunState::Stopped {
                cx.requeue(run);
            }
            cx.release(run);
            Ok(())
        }
    }
}

/// The agent finished its turn: run the checks on what it committed.
fn check(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    if let Some(why) = cx.runner.check_slots.busy(kernel::now_ms()) {
        let reason = crate::slots::busy_reason(&why);
        return crate::room::wait(cx, run, &Action::Check, &reason);
    }
    let Some(_slot) = cx.runner.check_slots.try_take()? else {
        return crate::room::wait(cx, run, &Action::Check, crate::slots::WAITING);
    };
    // What it served is gone: the next preview serves this round.
    crate::browse::stop(cx, run);
    if merge::commit_leftovers(&run.worktree, &run.id)? {
        cx.log(
            &run.id,
            "system",
            "committed what the agent left uncommitted",
        )?;
    }
    let head = crate::worktree::head(&run.worktree)?;
    if run.pr.as_ref().is_some_and(|p| p.pushed == head) {
        cx.log(&run.id, "system", "nothing new for its pull request")?;
        cx.step(&run.id, &Step::Unchanged)?;
        return Ok(());
    }
    let changed = changed_files(&run.worktree)?;
    if changed.is_empty() && run.reported {
        cx.log(
            &run.id,
            "system",
            "finished with its report; no file changed",
        )?;
        cx.step(&run.id, &Step::Reported)?;
        return Ok(());
    }
    if changed.is_empty() {
        let why = "the agent finished without changing anything".to_owned();
        cx.runner.update(cx.kernel, &run.id, |r| {
            r.state = RunState::Failed;
            r.reason = Some(why.clone());
            r.pending = Some(Action::Release { why: why.clone() });
            Ok(())
        })?;
        cx.runner.poke();
        return cx.log(&run.id, "error", &why);
    }
    // The diff is known: what the run changed is what its task declares now.
    let mine: Vec<String> = changed.iter().map(|f| run.worktree.to_project(f)).collect();
    let run = &crate::scope::record(cx.runner, cx.kernel, run, &mine);
    let dir = run.worktree.dir();
    let dir = Path::new(&dir);
    let env = crate::cleanup::cache::env(dir);
    let slots = &cx.runner.check_slots;
    let busy = || slots.busy(kernel::now_ms()).is_some();
    let outcomes = crate::verify::run_all(dir, &cx.config.verify_steps, &env, &busy);
    let again = crate::verify_clock::run_again(&outcomes, run.check_retried.as_deref(), &head);
    let failed = crate::checked::report(cx, run, &outcomes, again)?;
    let checks: Vec<Check> = outcomes.iter().map(crate::checked::check).collect();
    if again {
        return crate::checked::run_again(cx, run, checks, &head);
    }
    let review = failed.is_none() && crate::pull::wants_review(&cx.config, run, &changed);
    let security = failed.is_none() && crate::security::wants(&cx.config.security, run, &head);
    let browse = failed.is_none() && cx.config.preview.is_some();
    let (_, ()) = cx.runner.update(cx.kernel, &run.id, |r| {
        r.checks = checks;
        r.shots.clear();
        r.reason = failed.as_ref().map(crate::checked::reason);
        Ok(())
    })?;
    cx.step(
        &run.id,
        &Step::Checked {
            ok: failed.is_none(),
            review,
            security,
            browse,
        },
    )?;
    Ok(())
}

/// Start a reviewer on the run's diff.
pub(crate) fn start_review(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let t = task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let head = crate::worktree::head(&run.worktree)?;
    let diff = merge::diff_text(&run.worktree, DIFF_CHARS)?;
    let prompt = review::prompt(&review::ReviewInput {
        task_id: &run.task,
        title: text(&t, "title"),
        body: text(&t, "body"),
        round: run.round,
        base: &run.worktree.base_sha,
        head: &head,
        diff: &diff,
    });
    set_prompt(cx.kernel, &run.id, prompt)?;
    cx.log(&run.id, "review", "a reviewer is reading the diff")?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Review)?;
    Ok(())
}

/// Make `prompt` the next phase's opening prompt.
pub(crate) fn set_prompt(kernel: &Kernel, id: &str, prompt: String) -> Result<(), RpcError> {
    kernel.write(|w| {
        let mut spec = store::spec(w.conn(), id)?;
        spec.current = prompt;
        store::save_spec(w.conn(), id, &spec)
    })
}

/// Make `prompt` the next turn of a resumed agent; one that cannot be
/// resumed starts over, so it is given the task again.
pub(crate) fn set_resume_prompt(kernel: &Kernel, run: &Run, prompt: &str) -> Result<(), RpcError> {
    kernel.write(|w| {
        let mut spec = store::spec(w.conn(), &run.id)?;
        spec.current = if !run.adapter.abilities().resume || run.agent_session.is_none() {
            format!("{}\n\n{prompt}", spec.prompt)
        } else {
            prompt.to_owned()
        };
        store::save_spec(w.conn(), &run.id, &spec)
    })
}

/// Read the finished review into a verdict for the pull request, record
/// its findings on the task, and go on to open it. A review never blocks.
fn judge(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let said = cx
        .kernel
        .read(|c| store::last_text(c, &run.id, "result", Phase::Review))?
        .unwrap_or_default();
    let parsed = review::parse_output(&said, &format!("review:{}", run.agent));
    let mut findings = parsed.clone().unwrap_or_default();
    let changed = changed_files(&run.worktree)?;
    findings.extend(review::scan_destructive(
        Path::new(&run.worktree.path),
        &changed,
    ));
    for f in &findings {
        let mut entry = serde_json::to_value(f).unwrap_or_default();
        entry["run"] = Value::from(run.id.clone());
        entry["round"] = Value::from(run.round);
        let _ = cx.op(
            "task.append",
            json!({ "project": run.project, "id": run.task, "kind": "finding", "entry": entry }),
        );
    }
    let verdict = match &parsed {
        Ok(_) => crate::pull::verdict(&run.agent, Ok(&findings)),
        Err(why) => crate::pull::verdict(&run.agent, Err(why)),
    };
    cx.log(
        &run.id,
        "review",
        &format!("review round {}: {} finding(s)", run.round, findings.len()),
    )?;
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.verdict = Some(verdict);
        r.review_asked = false;
        Ok(())
    })?;
    cx.step(&run.id, &Step::Reviewed)?;
    Ok(())
}
