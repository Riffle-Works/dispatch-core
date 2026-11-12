//! The pipeline worker: carries each run's pending action out, one at a
//! time, so landings never overlap. What is pending is stored on the run,
//! so a core that restarts picks up where the last one stopped.

use std::path::Path;
use std::sync::Weak;

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::config::RunnerConfig;
use crate::merge;
use crate::model::{Action, Phase, Policy, Run, RunState, Step, advance};
use crate::review::{self, Finding};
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
        while let Some(run) = next(&kernel) {
            let id = run.id.clone();
            if let Err(err) = carry_out(&r, &kernel, &run) {
                let why = format!("the runner could not go on: {}", err.message);
                let _ = r.update(&kernel, &id, |run| {
                    run.state = RunState::Failed;
                    run.pending = None;
                    run.reason = Some(why.clone());
                    Ok(())
                });
                let _ = r.log(&kernel, &id, "error", &why);
            }
        }
    }
}

/// The oldest run with something pending.
fn next(kernel: &Kernel) -> Option<Run> {
    kernel
        .read(store::list)
        .ok()?
        .into_iter()
        .find(|r| r.pending.is_some())
}

pub(crate) struct Ctx<'a> {
    pub runner: &'a Runner,
    pub kernel: &'a Kernel,
    pub project: String,
    pub config: RunnerConfig,
}

impl Ctx<'_> {
    pub(crate) fn policy(&self) -> Policy {
        Policy {
            fix_cap: self.config.fix_cap,
            auto_merge: self.config.rung >= 4,
        }
    }

    pub(crate) fn op(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.runner.op(self.kernel, method, params)
    }

    pub(crate) fn log(&self, run: &str, kind: &str, text: &str) -> Result<(), RpcError> {
        self.runner.log(self.kernel, run, kind, text)
    }

    /// Apply a step's outcome: the new state, and the next pending action.
    pub(crate) fn step(&self, id: &str, step: &Step) -> Result<Run, RpcError> {
        let policy = self.policy();
        let (run, ()) = self.runner.update(self.kernel, id, |r| {
            let (state, action) = advance(r, step, policy);
            r.state = state;
            r.pending = (action != Action::Nothing).then_some(action);
            if let Action::ToPerson { why } = r.pending.as_ref().unwrap_or(&Action::Nothing) {
                r.reason = Some(why.clone());
            }
            Ok(())
        })?;
        self.show(&run);
        Ok(run)
    }

    /// Move the task's status along with the run: in review once ready.
    pub(crate) fn show(&self, run: &Run) {
        let roles = &self.config.statuses.roles;
        let status = match run.state {
            RunState::Ready => Some(roles.review.clone()),
            RunState::Merging => roles.landing.clone(),
            _ => None,
        };
        if let Some(status) = status {
            let _ = self.op(
                "task.set",
                json!({ "project": run.project, "id": run.task, "status": status }),
            );
        }
    }

    pub(crate) fn comment(&self, run: &Run, text: &str) {
        let _ = self.op(
            "task.comment",
            json!({ "project": run.project, "id": run.task, "text": text }),
        );
    }

    pub(crate) fn release(&self, run: &Run) {
        let _ = self.op(
            "task.release",
            json!({ "project": run.project, "id": run.task, "holder": run.id }),
        );
    }
}

fn carry_out(runner: &Runner, kernel: &Kernel, run: &Run) -> Result<(), RpcError> {
    let project = project(runner, kernel, &run.project)?;
    let config = RunnerConfig::read(Path::new(&project.path))?;
    let cx = Ctx {
        runner,
        kernel,
        project: project.path,
        config,
    };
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
        Action::Review => start_review(&cx, run),
        Action::Judge => judge(&cx, run),
        Action::Fix { round, why } => start_fix(&cx, run, round, &why),
        Action::Verify => verify(&cx, run).map(|_| ()),
        Action::Merge => crate::landing::land(&cx, run),
        Action::Close => crate::landing::close(&cx, run),
        Action::Resume => crate::asked::resume(&cx, run),
        Action::ToPerson { why } => {
            cx.comment(run, &format!("Run {} needs a person: {why}", run.id));
            let _ = cx.op(
                "task.set",
                json!({ "project": run.project, "id": run.task,
                        "assignee": format!("human:{}", runner.sessions.reader.operator) }),
            );
            cx.release(run);
            cx.log(&run.id, "system", &format!("handed to a person: {why}"))
        }
        Action::Release { why } => {
            cx.comment(run, &format!("Run {} stopped: {why}", run.id));
            cx.release(run);
            Ok(())
        }
    }
}

fn start_review(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    if merge::commit_leftovers(&run.worktree, &run.id)? {
        cx.log(
            &run.id,
            "system",
            "committed what the agent left uncommitted",
        )?;
    }
    let changed = changed_files(&run.worktree)?;
    if changed.is_empty() {
        let why = "the agent finished without changing anything".to_owned();
        cx.runner.update(cx.kernel, &run.id, |r| {
            r.state = RunState::NeedsPerson;
            r.reason = Some(why.clone());
            r.pending = Some(Action::ToPerson { why: why.clone() });
            Ok(())
        })?;
        cx.runner.poke();
        return Ok(());
    }
    // The diff is known: what the run changed is what its task declares now.
    let run = &crate::scope::record(cx.runner, cx.kernel, run, &changed);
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
    set_prompt(cx, &run.id, prompt)?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Review)?;
    Ok(())
}

fn set_prompt(cx: &Ctx<'_>, id: &str, prompt: String) -> Result<(), RpcError> {
    cx.kernel.write(|w| {
        let mut spec = store::spec(w.conn(), id)?;
        spec.current = prompt;
        store::save_spec(w.conn(), id, &spec)
    })
}

/// Read the review's findings, add the runner's own checks, record them on
/// the task, and move on.
fn judge(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let said = cx
        .kernel
        .read(|c| store::last_text(c, &run.id, "result", Phase::Review))?
        .unwrap_or_default();
    let mut findings = match review::parse_output(&said, &format!("review:{}", run.agent)) {
        Ok(f) => f,
        Err(why) => {
            let why = format!("its review gave no findings the runner could read ({why})");
            cx.runner.update(cx.kernel, &run.id, |r| {
                r.state = RunState::Failed;
                r.reason = Some(why.clone());
                Ok(())
            })?;
            return cx.log(&run.id, "error", &why);
        }
    };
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
    let blocking = findings.iter().filter(|f| f.blocks()).count();
    cx.log(
        &run.id,
        "review",
        &format!(
            "review round {}: {} finding(s), {blocking} blocking",
            run.round,
            findings.len()
        ),
    )?;
    cx.step(&run.id, &Step::Reviewed { blocking })?;
    cx.runner.poke();
    Ok(())
}

/// The findings of the last review round that block the merge.
fn open_findings(cx: &Ctx<'_>, run: &Run) -> Vec<Finding> {
    let Ok(t) = task(cx.runner, cx.kernel, &run.project, &run.task) else {
        return Vec::new();
    };
    t["records"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] == "finding" && r["entry"]["run"] == run.id.as_str())
        .filter(|r| r["entry"]["round"] == run.round)
        .filter_map(|r| serde_json::from_value::<Finding>(r["entry"].clone()).ok())
        .filter(Finding::blocks)
        .collect()
}

fn start_fix(cx: &Ctx<'_>, run: &Run, round: u32, why: &str) -> Result<(), RpcError> {
    let findings = open_findings(cx, run);
    let evidence = cx
        .kernel
        .read(|c| store::entries(c, &run.id, 0))?
        .into_iter()
        .rev()
        .find(|e| e.kind == "verify" && e.text.starts_with("failed"))
        .map(|e| e.text);
    let mut prompt = review::fix_prompt(round, why, &findings, evidence.as_deref());
    if !run.adapter.abilities().resume {
        // A one-shot agent starts over: it needs the task again.
        let spec = cx.kernel.read(|c| store::spec(c, &run.id))?;
        prompt = format!("{}\n\n{prompt}", spec.prompt);
    }
    set_prompt(cx, &run.id, prompt)?;
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.round = round;
        Ok(())
    })?;
    cx.log(&run.id, "system", &format!("fix round {round}: {why}"))?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Fix)?;
    Ok(())
}

/// Run the verify steps; true when they all passed.
pub(crate) fn verify(cx: &Ctx<'_>, run: &Run) -> Result<bool, RpcError> {
    let outcomes = crate::verify::run_all(Path::new(&run.worktree.path), &cx.config.verify_steps);
    let failed = outcomes.iter().find(|o| !o.ok).cloned();
    for o in &outcomes {
        let text = if o.ok {
            format!("passed {}: {}", o.name, o.command)
        } else {
            format!(
                "failed {}: {} (exit {:?})\n{}",
                o.name, o.command, o.code, o.output
            )
        };
        cx.log(&run.id, "verify", &text)?;
    }
    if let Some(o) = &failed {
        let entry = json!({ "type": "verify", "run": run.id, "step": o.name, "command": o.command,
                            "exitCode": o.code, "ok": false, "output": o.output });
        let _ = cx.op(
            "task.append",
            json!({ "project": run.project, "id": run.task, "kind": "evidence", "entry": entry }),
        );
    }
    let step = Step::Verified {
        ok: failed.is_none(),
        failed: failed.map(|o| o.name),
    };
    // Verify inside a landing is the landing's to decide.
    if run.state == RunState::Verifying {
        cx.step(&run.id, &step)?;
        cx.runner.poke();
    }
    Ok(matches!(step, Step::Verified { ok: true, .. }))
}
