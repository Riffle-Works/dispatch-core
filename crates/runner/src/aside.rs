//! A run's checks, run aside: the pipeline's one thread decides and writes
//! everything, and only the check commands run on a thread of their own, so
//! minutes of checks never hold the other runs. A check takes a slot
//! (`slots`) before it starts and its thread frees it once the commands
//! ended; what they came to is applied by the pipeline, and only to a run
//! that still waits for it. A run that moved on meanwhile (stopped, merged)
//! has its commands ended first, and only then what it has pending done.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Weak};

use kernel::Kernel;
use kernel::rpc::RpcError;

use crate::config::RunnerConfig;
use crate::leftovers;
use crate::line::Place;
use crate::merge;
use crate::model::{Action, Check, Run, RunState, Step};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::slots::{Slot, Slots, WAITING, busy_reason, is_waiting};
use crate::store;
use crate::verify::Outcome;
use crate::worktree::changed_files;

/// What a check's commands came to; an error when their thread panicked.
type Ended = std::thread::Result<Vec<Outcome>>;

/// One run's checks under way, and what they were started with.
struct Job {
    /// Set to end its commands.
    stop: Arc<AtomicBool>,
    /// The project's folder.
    project: String,
    config: RunnerConfig,
    /// The commit they check.
    head: String,
    /// The files the run changed.
    changed: Vec<String>,
    /// Nothing else is checked beside it: see [`by_itself`].
    alone: bool,
}

/// The checks under way, by run.
pub(crate) struct Aside {
    runner: Weak<Runner>,
    running: BTreeMap<String, Job>,
    tell: Sender<(String, Ended)>,
    ended: Receiver<(String, Ended)>,
    /// Why no check can start, once one could not in this pass: a slot freed
    /// since goes to the oldest run in the next.
    full: Option<String>,
    /// This core's place in the line for a slot, while a run waits for one.
    place: Option<Place>,
    /// Runs that are over, but whose project's settings cannot be read to
    /// end them: said once each.
    pub(crate) unread: BTreeSet<String>,
}

/// Whether `run`'s checks run and nothing else happened to it.
pub(crate) fn is_checking(run: &Run) -> bool {
    run.state == RunState::Checking && run.pending.is_none()
}

/// Whether `run` is checked with nothing beside it, whatever the slots: a
/// check of it timed out, and the next says whether it is slow by itself.
fn by_itself(run: &Run) -> bool {
    run.check_retried.is_some()
}

/// `run`'s check was cut short, so what it came to says nothing. A run that
/// came back to its checks meanwhile is checked afresh.
fn check_afresh(run: &mut Run) {
    if is_checking(run) {
        run.pending = Some(Action::Check);
    }
}

/// Take the check `r` has pending; false when it has none any more.
fn take_check(r: &mut Run) -> bool {
    let mine = r.pending == Some(Action::Check);
    if mine {
        r.pending = None;
        if is_waiting(r.reason.as_deref()) {
            r.reason = None;
        }
    }
    mine
}

/// The run was asked for an answer, gave it, and changed nothing.
fn only_reported(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    cx.log(
        &run.id,
        "system",
        "finished with its report; no file changed",
    )?;
    cx.step(&run.id, &Step::Reported)?;
    Ok(())
}

impl Aside {
    pub(crate) fn new(runner: Weak<Runner>) -> Aside {
        let (tell, ended) = channel();
        Aside {
            runner,
            running: BTreeMap::new(),
            tell,
            ended,
            full: None,
            place: None,
            unread: BTreeSet::new(),
        }
    }

    pub(crate) fn new_pass(&mut self) {
        // No run waited in the last pass: nor does this core.
        if self.full.take().is_none() {
            self.place = None;
        }
    }

    /// Whether nothing is to be done for `run` now: its checks run, or it
    /// waits to check and already says why.
    pub(crate) fn skips(&self, run: &Run) -> bool {
        self.running.contains_key(&run.id)
            || (run.pending == Some(Action::Check)
                && self.full.is_some()
                && run.reason == self.full)
    }

    /// A free slot on a calm machine, with no check running beside one that
    /// is to run `alone`; `full` says why when there is none.
    fn room(&mut self, slots: &Slots, alone: bool) -> Result<Option<Slot>, RpcError> {
        if self.full.is_none() {
            let apart =
                (alone && !self.running.is_empty()) || self.running.values().any(|j| j.alone);
            if apart {
                // It waits on this core's own checks, so it stands in no
                // one's way in the line.
                self.place = None;
                self.full = Some(WAITING.to_owned());
                return Ok(None);
            }
            if let Some(why) = slots.busy(kernel::now_ms()) {
                slots.wait_in_line(&mut self.place);
                self.full = Some(busy_reason(&why));
            } else if let Some(slot) = slots.take_in_line(&mut self.place)? {
                self.place = None;
                return Ok(Some(slot));
            } else {
                self.full = Some(WAITING.to_owned());
            }
        }
        Ok(None)
    }

    /// The agent finished its turn: start the checks on what it committed,
    /// or keep the run waiting for room.
    pub(crate) fn check(&mut self, cx: Ctx<'_>, run: &Run) -> Result<(), RpcError> {
        if run.state != RunState::Checking {
            // It moved on: nothing to check.
            cx.runner.update(cx.kernel, &run.id, |r| {
                if r.pending == Some(Action::Check) {
                    r.pending = None;
                }
                Ok(())
            })?;
            return Ok(());
        }
        // A report with nothing to check needs no slot to settle.
        if run.reported && crate::worktree::untouched(&run.worktree)? {
            let (run, mine) = cx
                .runner
                .update(cx.kernel, &run.id, |r| Ok(take_check(r)))?;
            return if mine {
                crate::browse::stop(&cx, &run);
                only_reported(&cx, &run)
            } else {
                Ok(())
            };
        }
        let Some(slot) = self.room(&cx.runner.check_slots, by_itself(run))? else {
            let reason = self.full.clone().unwrap_or_default();
            if run.reason.as_ref() == Some(&reason) {
                return Ok(()); // Still pending, and said.
            }
            return crate::room::wait(&cx, run, &Action::Check, &reason);
        };
        // Taken first: a check that fails is not retried forever.
        let (run, mine) = cx
            .runner
            .update(cx.kernel, &run.id, |r| Ok(take_check(r)))?;
        if mine {
            self.start(cx, &run, slot)
        } else {
            Ok(())
        }
    }

    fn start(&mut self, cx: Ctx<'_>, run: &Run, slot: Slot) -> Result<(), RpcError> {
        // What it served is gone: the next preview serves this round.
        crate::browse::stop(&cx, run);
        let left = leftovers::commit(&run.worktree, &run.id)?;
        if left.committed {
            cx.log(
                &run.id,
                "system",
                "committed what the agent left uncommitted",
            )?;
        }
        let held = leftovers::said(&left.held);
        if let Some(held) = &held {
            cx.log(&run.id, "system", held)?;
        }
        let head = crate::worktree::head(&run.worktree)?;
        if run.pr.as_ref().is_some_and(|p| p.pushed == head) {
            cx.log(&run.id, "system", "nothing new for its pull request")?;
            cx.step(&run.id, &Step::Unchanged)?;
            return Ok(());
        }
        let changed = changed_files(&run.worktree)?;
        if changed.is_empty() && run.reported {
            return only_reported(&cx, run);
        }
        if changed.is_empty() {
            let why = match held {
                Some(held) => format!("the agent finished without committing anything: {held}"),
                None => "the agent finished without changing anything".to_owned(),
            };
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
        crate::scope::record(cx.runner, cx.kernel, run, &mine);
        let stop = Arc::new(AtomicBool::new(false));
        let job = Job {
            stop: stop.clone(),
            project: cx.project,
            config: cx.config,
            head,
            changed,
            alone: by_itself(run),
        };
        let dir = run.worktree.dir();
        let steps = job.config.verify_steps.clone();
        let slots = cx.runner.check_slots.clone();
        self.spawn(&run.id, job, slot, move || {
            let dir = Path::new(&dir);
            let env = crate::cleanup::cache::env(dir);
            crate::verify::run_all(
                dir,
                &steps,
                &env,
                &|| slots.busy(kernel::now_ms()).is_some(),
                &|| stop.load(Ordering::Relaxed),
            )
        })
    }

    /// Run `work` for run `id` on a thread of its own, holding `slot`.
    fn spawn(
        &mut self,
        id: &str,
        job: Job,
        slot: Slot,
        work: impl FnOnce() -> Vec<Outcome> + Send + 'static,
    ) -> Result<(), RpcError> {
        let (run, tell, runner) = (id.to_owned(), self.tell.clone(), self.runner.clone());
        std::thread::Builder::new()
            .name("checks".into())
            .spawn(move || {
                let ended = catch_unwind(AssertUnwindSafe(work));
                // Free before it is told, so the next check finds it.
                drop(slot);
                let _ = tell.send((run, ended));
                if let Some(r) = runner.upgrade() {
                    r.poke();
                }
            })
            .map_err(|e| RpcError::internal(format!("start its checks: {e}")))?;
        self.running.insert(id.to_owned(), job);
        Ok(())
    }

    /// Apply what ended checks came to, and end those whose run moved on.
    pub(crate) fn settle(&mut self, runner: &Runner, kernel: &Kernel) {
        while let Ok((id, ended)) = self.ended.try_recv() {
            let Some(job) = self.running.remove(&id) else {
                continue;
            };
            if let Err(err) = finish(runner, kernel, &id, job, ended) {
                crate::pipeline::fail(runner, kernel, &id, &err);
            }
        }
        for (id, job) in &self.running {
            let moved_on = kernel
                .read(|c| store::get(c, id))
                .is_ok_and(|run| !run.as_ref().is_some_and(is_checking));
            if moved_on {
                job.stop.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for Aside {
    /// The runner is gone: no one waits for these.
    fn drop(&mut self) {
        for job in self.running.values() {
            job.stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Run `id`'s check commands ended: record them and move the run on, unless
/// it already moved on by itself.
fn finish(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    job: Job,
    ended: Ended,
) -> Result<(), RpcError> {
    let run = &kernel.read(|c| store::find(c, id))?;
    if !is_checking(run) {
        return Ok(());
    }
    if job.stop.load(Ordering::Relaxed) {
        runner.update(kernel, id, |r| {
            check_afresh(r);
            Ok(())
        })?;
        runner.poke();
        return Ok(());
    }
    let outcomes = ended.map_err(|_| RpcError::internal("its checks panicked"))?;
    let (head, changed) = (job.head, job.changed);
    let cx = &Ctx {
        runner,
        kernel,
        project: job.project,
        config: job.config,
    };
    let again = crate::verify_clock::run_again(&outcomes, run.check_retried.as_deref(), &head);
    let failed = crate::checked::report(cx, run, &outcomes, again)?;
    let checks: Vec<Check> = outcomes.iter().map(crate::checked::check).collect();
    if again {
        return crate::checked::run_again(cx, run, checks, &head);
    }
    let review = failed.is_none() && crate::pull::wants_review(&cx.config, run, &changed);
    let security = failed.is_none() && crate::security::wants(&cx.config.security, run, &head);
    let browse = failed.is_none() && cx.config.preview.is_some();
    let (_, still) = cx.runner.update(cx.kernel, &run.id, |r| {
        if !is_checking(r) {
            return Ok(false);
        }
        r.checks = checks;
        r.shots.clear();
        r.reason = failed.as_ref().map(crate::checked::reason);
        Ok(true)
    })?;
    if still {
        cx.step(
            &run.id,
            &Step::Checked {
                ok: failed.is_none(),
                review,
                security,
                browse,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn aside(dir: &Path) -> (Aside, Slots) {
        let slots = Slots {
            dir: dir.join("slots"),
            count: 1,
        };
        (Aside::new(Weak::new()), slots)
    }

    fn job(stop: &Arc<AtomicBool>) -> Job {
        Job {
            stop: stop.clone(),
            project: String::new(),
            config: RunnerConfig::read(Path::new("/dispatch-no-such-project")).unwrap(),
            head: String::new(),
            changed: Vec::new(),
            alone: false,
        }
    }

    fn run(state: &str, pending: &serde_json::Value) -> Run {
        serde_json::from_value(json!({
            "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
            "mode": "manual", "state": state, "phase": null, "round": 0, "session": null,
            "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0,
            "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
            "approvedTools": [], "landed": null, "pending": pending,
            "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
            "usage": serde_json::to_value(crate::model::Usages::default()).unwrap(),
            "model": null, "createdAtMs": 0, "updatedAtMs": 0
        }))
        .unwrap()
    }

    /// The slot, once what a forked child of another test held is let go.
    fn free(aside: &mut Aside, slots: &Slots) -> Slot {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            aside.new_pass();
            if let Some(slot) = aside.room(slots, false).unwrap() {
                return slot;
            }
            assert!(std::time::Instant::now() < deadline, "the slot is held");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_check_that_panics_frees_its_slot_and_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut aside, slots) = aside(tmp.path());
        let slot = free(&mut aside, &slots);
        aside
            .spawn("r-1", job(&Arc::default()), slot, || {
                panic!("a check broke")
            })
            .unwrap();
        let (id, ended) = aside.ended.recv().unwrap();
        assert_eq!(id, "r-1");
        assert!(ended.is_err());
        free(&mut aside, &slots);
    }

    #[test]
    fn a_slot_freed_within_a_pass_waits_for_the_next() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut aside, slots) = aside(tmp.path());
        let held = free(&mut aside, &slots);
        aside.new_pass();
        assert!(aside.room(&slots, false).unwrap().is_none());
        drop(held);
        assert!(
            aside.room(&slots, false).unwrap().is_none(),
            "not to a newer run"
        );
        free(&mut aside, &slots);
    }

    #[test]
    fn a_check_cut_short_is_run_afresh_only_when_its_run_checks_again() {
        let after = |state, pending| {
            let mut run = run(state, &pending);
            check_afresh(&mut run);
            (run.state, run.pending)
        };
        assert_eq!(
            after("checking", json!(null)),
            (RunState::Checking, Some(Action::Check))
        );
        assert_eq!(after("stopped", json!(null)), (RunState::Stopped, None));
        assert_eq!(after("ready", json!(null)), (RunState::Ready, None));
    }

    #[test]
    fn checks_are_told_to_stop_once_the_pipeline_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut aside, slots) = aside(tmp.path());
        let slot = free(&mut aside, &slots);
        let stop = Arc::<AtomicBool>::default();
        aside.spawn("r-1", job(&stop), slot, Vec::new).unwrap();
        drop(aside);
        assert!(stop.load(Ordering::Relaxed));
    }
}
