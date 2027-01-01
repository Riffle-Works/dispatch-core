//! The end of an agent's turn, and a run that waits on what it left
//! running: gathers what `completion` decides from, and carries out what
//! it decides. A waiting run stays `working` (or `fixing`) with no agent;
//! the pipeline looks at its jobs on each pass ([`sweep`]) and resumes the
//! same agent session once they are over.

use std::path::Path;

use kernel::Kernel;
use kernel::methods::Ctx as Call;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::completion::{
    Completion, HoldKind, Left, MAX_RESUMES, Next, ask_prompt, blocks, finish_prompt, how,
    jobs_prompt, read, waits_on_job,
};
use crate::jobs::{self, End, Job};
use crate::model::{Action, Adapter, Phase, Run, RunState};
use crate::pipeline::{Ctx, set_resume_prompt};
use crate::runtime::Runner;
use crate::store;

/// How `run`'s agent says whether it is done.
fn how_to(runner: &Runner, run: &Run) -> String {
    let command = (run.adapter == Adapter::OneShot).then(|| status_command(runner));
    how(command.as_deref())
}

/// What an agent without Dispatch's tools records its status with.
pub(crate) fn status_command(runner: &Runner) -> String {
    let exe = crate::prompt::shell_word(&runner.exe.to_string_lossy());
    format!("{exe} call run.record")
}

fn head(run: &Run) -> String {
    crate::worktree::head(&run.worktree).unwrap_or_default()
}

/// What `run`'s agent left as its turn ends.
fn left(runner: &Runner, kernel: &Kernel, run: &Run) -> Result<Left, RpcError> {
    let worktree = Path::new(&run.worktree.path);
    let clean = crate::git::git_lines(worktree, &["status", "--porcelain"])
        .is_ok_and(|changed| changed.is_empty());
    let jobs = match jobs::folder(&runner.check_slots, &run.id) {
        Some(dir) => kernel.read(|c| {
            // A reviewer's are not the agent's.
            let mine = |session: &str| {
                store::run_of_session(c, session)
                    .ok()
                    .flatten()
                    .is_some_and(|(id, phase)| id == run.id && !phase.is_review())
            };
            Ok(jobs::live(&dir, mine, kernel::now_ms()))
        })?,
        None => Vec::new(),
    };
    Ok(Left {
        session: run.session.clone().unwrap_or_default(),
        head: head(run),
        clean,
        jobs,
    })
}

/// A turn of `run`'s agent ended well: what that means, with the prompt for
/// its next turn saved when it gets one.
pub(crate) fn ended(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
) -> Result<(Completion, Next), RpcError> {
    let mut completion = run.completion.clone().unwrap_or_default();
    let next = completion.turn_ended(left(runner, kernel, run)?);
    let how = how_to(runner, run);
    match &next {
        Next::Finish => {
            let left = completion.stated.as_ref().and_then(|s| s.left.as_deref());
            set_resume_prompt(kernel, run, &finish_prompt(left, &how))?;
        }
        Next::Ask => set_resume_prompt(kernel, run, &ask_prompt(&how))?,
        Next::Check | Next::Wait | Next::Hold(_) => {}
    }
    Ok((completion, next))
}

/// Put `next` on `run`, whose turn ended, unless it goes on to its checks.
/// What its log says of it.
pub(crate) fn apply(run: &mut Run, completion: Completion, next: &Next) -> Option<String> {
    let said = match next {
        Next::Check => {
            run.completion = Some(completion);
            return None;
        }
        Next::Wait => {
            let why = completion.waiting_words();
            run.pending = None;
            run.reason = Some(why.clone());
            format!("its turn ended {why}; it is resumed once that is over")
        }
        Next::Finish => {
            run.pending = Some(Action::Resume);
            run.reason = None;
            format!(
                "its agent says it is not done; resuming it to finish ({} of {MAX_RESUMES})",
                completion.resumed
            )
        }
        Next::Ask => {
            run.pending = Some(Action::Resume);
            run.reason = None;
            "its agent did not say whether it is done; asking it".to_owned()
        }
        Next::Hold(hold) => {
            run.state = RunState::ChecksFailed;
            run.pending = None;
            run.reason = Some(hold.why.clone());
            hold.why.clone()
        }
    };
    run.completion = Some(completion);
    Some(said)
}

/// Look at the jobs of every run that waits on some, and resume the agent
/// of each whose jobs are all over, telling it how they came out.
pub(crate) fn sweep(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    forget(runner, kernel)?;
    let limit = jobs::limit_from_env();
    let waiting = kernel.read(store::unfinished)?;
    for run in waiting.iter().filter(|r| waits_on_job(r)) {
        look(runner, kernel, run, limit)?;
    }
    Ok(())
}

fn look(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    limit: Option<std::time::Duration>,
) -> Result<(), RpcError> {
    let Some(was) = run.completion.as_ref().map(|c| c.waiting.clone()) else {
        return Ok(());
    };
    let dir = jobs::folder(&runner.check_slots, &run.id).unwrap_or_default();
    let now = kernel::now_ms();
    let seen: Vec<(Job, Result<Job, End>)> = was
        .iter()
        .map(|j| (j.clone(), jobs::now(&dir, j, now, limit)))
        .collect();
    if seen.iter().any(|(_, s)| s.is_ok()) {
        // Those over stay listed as they were: they are told together.
        let is: Vec<Job> = seen.into_iter().map(|(j, s)| s.unwrap_or(j)).collect();
        if is != was {
            runner.update(kernel, &run.id, |r| {
                if waits_on_job(r)
                    && let Some(c) = &mut r.completion
                {
                    c.waiting = is;
                    r.reason = Some(c.waiting_words());
                }
                Ok(())
            })?;
        }
        return Ok(());
    }
    let ends: Vec<(Job, End)> = seen
        .into_iter()
        .filter_map(|(j, s)| s.err().map(|e| (j, e)))
        .collect();
    set_resume_prompt(kernel, run, &jobs_prompt(&ends, &how_to(runner, run)))?;
    let (_, resumed) = runner.update(kernel, &run.id, |r| {
        // Stopped, or spoken to, meanwhile.
        if !waits_on_job(r) {
            return Ok(false);
        }
        if let Some(c) = &mut r.completion {
            c.waiting.clear();
            let on = ends.iter().filter(|(_, e)| *e == End::Overdue);
            c.told.extend(on.map(|(j, _)| j.id.clone()));
        }
        r.pending = Some(Action::Resume);
        r.reason = None;
        Ok(true)
    })?;
    if resumed {
        let said: Vec<String> = ends.iter().map(|(j, e)| j.ended(e)).collect();
        let said = format!("{}; resuming the agent", said.join("; "));
        runner.log(kernel, &run.id, "system", &said)?;
        runner.poke();
    }
    Ok(())
}

/// Remove the job records of this core's runs that are over.
fn forget(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    for id in jobs::recorded(&runner.check_slots) {
        // Another core of this home may have a run this one does not know.
        let over = kernel
            .read(|c| store::get(c, &id))?
            .is_some_and(|r| !r.is_unfinished());
        if let (true, Some(dir)) = (over, jobs::folder(&runner.check_slots, &id)) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    Ok(())
}

/// Whether `run` may not open or merge yet: it then stops for a decision,
/// unless its agent is already back at work.
pub(crate) fn not_yet(cx: &Ctx<'_>, run: &Run) -> Result<bool, RpcError> {
    let Some(why) = blocks(run) else {
        return Ok(false);
    };
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.merging = None;
        if r.phase.is_none()
            && matches!(
                r.state,
                RunState::Checking
                    | RunState::Browsing
                    | RunState::Reviewing
                    | RunState::Ready
                    | RunState::PrOpen
            )
        {
            if let Some(c) = &mut r.completion
                && c.hold.is_none()
            {
                c.stop(HoldKind::Unfinished);
            }
            r.state = RunState::ChecksFailed;
            r.pending = None;
            r.reason = blocks(r);
        }
        Ok(())
    })?;
    cx.log(
        &run.id,
        "merge",
        &format!("nothing opened or merged: {why}"),
    )?;
    Ok(true)
}

/// The agent says whether it is done (`run.record`, kind `status`).
pub(crate) fn record(
    runner: &Runner,
    ctx: &Call<'_>,
    run: &Run,
    phase: Phase,
    entry: &Value,
) -> Result<Value, RpcError> {
    let session = run.session.clone().unwrap_or_default();
    let stated = read(entry, phase, head(run), session, kernel::now_ms())
        .map_err(RpcError::invalid_params)?;
    let done = stated.done;
    runner.update(ctx.kernel, &run.id, |r| {
        let c = r.completion.get_or_insert_default();
        c.stated = Some(stated);
        c.asked = false;
        Ok(())
    })?;
    let said = if done { "done" } else { "not done" };
    runner.log(
        ctx.kernel,
        &run.id,
        "system",
        &format!("its agent says it is {said}"),
    )?;
    Ok(json!({ "recorded": true, "done": done }))
}
