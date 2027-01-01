//! The pipeline worker: carries each run's pending action out, one at a
//! time. What is pending is stored on the run, so a core that restarts
//! picks up where the last one stopped. Only a run's check commands run
//! elsewhere (`aside`), so they never hold the other runs.
//!
//! A turn ends the work only when the agent says it is done and left no job
//! running (`turn_end`). After that the only automatic step is the checks (with a
//! browser step when the project has a `preview`). A pass runs the
//! security pass on a head it has not read (`security`), then a review
//! when one is wanted, then opens (or updates) the run's pull request; a
//! failure, or a review its gate stops on, waits on the Overseer and its
//! person.

use std::path::Path;
use std::sync::Weak;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::aside::Aside;
use crate::config::RunnerConfig;
use crate::merge;
use crate::model::{Action, Phase, Run, RunState, Step, take};
use crate::review;
use crate::runtime::Runner;
use crate::start::{project, task, text};
use crate::store;
use crate::worktree::changed_files;

/// How much of the diff a review prompt carries.
const DIFF_CHARS: usize = 60_000;

/// Run until the runner is gone.
pub fn work(runner: &Weak<Runner>) {
    let mut aside = Aside::new(runner.clone());
    while let Some(r) = runner.upgrade() {
        r.wait();
        let Ok(kernel) = r.kernel() else { continue };
        // A run whose person answered goes on; one that fails to is tried
        // again on the next wake.
        let _ = crate::asked::resume_answered(&r, &kernel);
        let _ = crate::person::resume_spoken(&r, &kernel);
        let _ = crate::mailed::resume_mailed(&r, &kernel);
        let _ = crate::turn_end::sweep(&r, &kernel);
        let _ = crate::stall::sweep(&r, &kernel);
        let _ = crate::retry::at_reset(&r, &kernel);
        // A run waiting for room (a check slot, the busy machine) is passed
        // over until the next pass, so it never holds up the rest.
        let mut waiting = std::collections::BTreeSet::new();
        aside.new_pass();
        loop {
            aside.settle(&r, &kernel);
            let Some(run) = next(&kernel, |r| waiting.contains(&r.id) || aside.skips(r)) else {
                break;
            };
            let id = run.id.clone();
            let carried = carry_out(&r, &kernel, &run, &mut aside);
            if kernel
                .read(|c| store::find(c, &id))
                .is_ok_and(|now| crate::slots::is_waiting(now.reason.as_deref()))
                || aside.unread.contains(&id)
            {
                waiting.insert(id.clone());
            }
            if let Err(err) = carried {
                fail(&r, &kernel, &id, &err);
            }
        }
    }
}

/// The runner could not carry out what run `id` had pending.
pub(crate) fn fail(runner: &Runner, kernel: &Kernel, id: &str, err: &RpcError) {
    let why = format!("the runner could not go on: {}", err.message);
    let _ = runner.update(kernel, id, |run| {
        // Stopped or landed: a step that failed does not change that.
        if run.state.is_over() {
            return Ok(());
        }
        run.state = RunState::Failed;
        // Over, so its task goes back (releasing never fails, so this does
        // not come round again).
        run.pending = Some(Action::Release { why: why.clone() });
        run.reason = Some(why.clone());
        Ok(())
    });
    let _ = runner.log(kernel, id, "error", &why);
}

/// The oldest run with something pending, of those `skip` leaves.
fn next(kernel: &Kernel, skip: impl Fn(&Run) -> bool) -> Option<Run> {
    kernel
        .read(store::unfinished)
        .ok()?
        .into_iter()
        .find(|r| r.pending.is_some() && !skip(r))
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

/// Take `action` from run `id`; false when something else is pending by now
/// (its person stopped it), which then comes round by itself.
fn take_pending(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    action: &Action,
) -> Result<bool, RpcError> {
    let (_, mine) = runner.update(kernel, id, |r| {
        let mine = r.pending.as_ref() == Some(action);
        if mine {
            r.pending = None;
        }
        Ok(mine)
    })?;
    Ok(mine)
}

/// A run that is over, whose project is gone: nothing is left to tidy.
fn drop_over(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    action: &Action,
    err: &RpcError,
) -> Result<(), RpcError> {
    if !take_pending(runner, kernel, &run.id, action)? {
        return Ok(());
    }
    let said = format!("its last step was left undone: {}", err.message);
    runner.log(kernel, &run.id, "error", &said)
}

fn carry_out(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    aside: &mut Aside,
) -> Result<(), RpcError> {
    let Some(action) = run.pending.clone() else {
        return Ok(());
    };
    let cx = match Ctx::of(runner, kernel, &run.project) {
        Ok(cx) => cx,
        Err(err) if run.state.is_over() => {
            return match project(runner, kernel, &run.project) {
                Err(gone) if gone.kind == ErrorKind::NotFound => {
                    drop_over(runner, kernel, run, &action, &gone)
                }
                // Its settings cannot be read just now: what ends it stays
                // pending until they can.
                _ => {
                    if aside.unread.insert(run.id.clone()) {
                        let said = format!("what ends it waits: {}", err.message);
                        runner.log(kernel, &run.id, "error", &said)?;
                    }
                    Ok(())
                }
            };
        }
        Err(err) => return Err(err),
    };
    aside.unread.remove(&run.id);
    if action == Action::Check {
        return aside.check(cx, run);
    }
    // Taken first: an action that fails is not retried forever.
    if !take_pending(runner, kernel, &run.id, &action)? {
        return Ok(());
    }
    match action {
        Action::Nothing | Action::Check => Ok(()),
        Action::Retired => cx.log(
            &run.id,
            "system",
            "an action from before runs landed through pull requests was dropped",
        ),
        Action::Launch => crate::room::launch(&cx, run),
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

/// Start a reviewer on the run's diff, with what the task links, past
/// decisions, overlapping work and the project's criteria.
pub(crate) fn start_review(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let t = task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let head = crate::worktree::head(&run.worktree)?;
    let diff = merge::diff_text(&run.worktree, DIFF_CHARS)?;
    let changed = changed_files(&run.worktree)?;
    let (title, body) = (text(&t, "title"), text(&t, "body"));
    let mine: Vec<String> = changed.iter().map(|f| run.worktree.to_project(f)).collect();
    let g = crate::review_gather::gather(cx, run, title, body, &mine);
    let criteria = crate::review_config::applying(&cx.config.review_criteria, &mine);
    let prompt = review::prompt(&review::ReviewInput {
        task_id: &run.task,
        title,
        body,
        round: run.round,
        base: &run.worktree.base_sha,
        head: &head,
        diff: &diff,
        docs: g.docs.as_deref(),
        decisions: &g.decisions,
        overlaps: &g.overlaps,
        criteria: &criteria,
        unread: &g.unread,
    });
    set_prompt(cx.kernel, &run.id, prompt)?;
    let mut said = format!(
        "a reviewer is reading the diff ({} linked doc section, {} past decision(s), {} \
         overlapping, {} criteria)",
        if g.docs.is_some() { "with a" } else { "no" },
        g.decisions.len(),
        g.overlaps.len(),
        criteria.len()
    );
    if !g.unread.is_empty() {
        said.push_str("; not read: ");
        said.push_str(&g.unread.join("; "));
    }
    cx.log(&run.id, "review", &said)?;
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
/// its findings on the run and the task, and go on to open it; under
/// `review.gate: critical`, a critical finding stops it for the Overseer
/// instead, like failed checks.
fn judge(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let said = cx
        .kernel
        .read(|c| store::last_text(c, &run.id, "result", Phase::Review))?
        .unwrap_or_default();
    let parsed = review::parse_output(&said, &format!("review:{}", run.agent));
    let mut findings = parsed.clone().unwrap_or_default();
    review::apply_criteria(&mut findings, &cx.config.review_criteria);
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
    let gated = review::gated(cx.config.review_gate, &findings);
    let head = crate::worktree::head(&run.worktree)?;
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.verdict = Some(verdict);
        r.findings = findings;
        // A run the gate stopped is reviewed again once it is fixed.
        r.review_asked = gated.is_some();
        review::hold(&mut r.gated_heads, &head, gated.is_some(), parsed.is_ok());
        if let Some(why) = &gated {
            r.reason = Some(why.lines().next().unwrap_or(why).to_owned());
        }
        Ok(())
    })?;
    match gated {
        Some(why) => {
            // Logged as a failed check, so a send-back carries it to the
            // agent as `## What failed`.
            cx.log(&run.id, "verify", &format!("failed review: {why}"))?;
            cx.step(&run.id, &Step::Gated)?;
        }
        None => {
            cx.step(&run.id, &Step::Reviewed)?;
        }
    }
    Ok(())
}
