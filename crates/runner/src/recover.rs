//! When the core starts again: runs that were live. A run's phase is hosted
//! by `run-host` in a held terminal, which outlives the core; a restart
//! only pauses it, and the terminal is followed again. When that terminal
//! is gone (the machine restarted, or its holder was killed), or the core
//! died in the middle of a step of its own, the run goes on where it was:
//! its agent's session resumes in the same worktree, told only
//! [`RESTARTED`]; checks run again; a review starts again; a run still
//! starting starts again. A run whose agent cannot be resumed is
//! `interrupted`, never failed: `run.retry` resumes it.

use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use terminals::store::State;

use crate::model::{Action, Phase, Run, RunState};
use crate::runtime::{RunEvent, Runner};
use crate::store::{self, Spec};

/// What a resumed agent is told.
pub const RESTARTED: &str = "Dispatch restarted; continue where you were.";

/// What becomes of a run that was live when the core stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum Recovery {
    /// Nothing: its host still runs and is followed again, it waits on a
    /// person, or the pipeline already has it pending.
    Leave,
    /// Its agent's session resumes, told [`RESTARTED`].
    Resume,
    /// It moves to this state and the pipeline does this again.
    Redo(RunState, Action),
    /// It cannot go on by itself, for this reason.
    Interrupt(String),
}

/// What becomes of `run`, whose phase terminal the store has as `terminal`.
pub fn recovery(run: &Run, terminal: Option<State>) -> Recovery {
    use RunState as S;
    let live = matches!(
        run.state,
        S::Starting | S::Working | S::Fixing | S::Checking | S::Browsing | S::Reviewing
    );
    if !live || run.pending.is_some() {
        return Recovery::Leave;
    }
    let Some(phase) = run.phase else {
        // No agent ran: the core's own step was cut off.
        return match run.state {
            S::Starting => Recovery::Redo(S::Starting, Action::Launch),
            S::Checking | S::Browsing | S::Reviewing => Recovery::Redo(S::Checking, Action::Check),
            _ => Recovery::Interrupt("it was between steps and none was left to do".into()),
        };
    };
    if matches!(terminal, Some(State::Starting | State::Live)) {
        return Recovery::Leave;
    }
    match phase {
        Phase::Review => Recovery::Redo(run.state, Action::Review),
        Phase::Security => Recovery::Redo(run.state, Action::Security),
        _ if run.state == S::Starting => Recovery::Redo(S::Starting, Action::Launch),
        _ if !run.adapter.abilities().resume => {
            Recovery::Interrupt(format!("{} cannot resume a session", run.agent))
        }
        _ if run.agent_session.is_none() => {
            Recovery::Interrupt("its agent never named a session to resume".into())
        }
        _ => Recovery::Resume,
    }
}

/// Whether `command` (a process's command line) runs `program` (a path or
/// a name on `PATH`): the program it names first is the agent's, by name.
/// A pid the last core recorded may since belong to something else, which
/// is never stopped.
pub fn runs(command: &str, program: &str) -> bool {
    let name = |path: &str| {
        let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
        file.strip_suffix(".exe").unwrap_or(file).to_owned()
    };
    let first = command.split_whitespace().next().unwrap_or_default();
    let want = name(program);
    !want.is_empty() && name(first) == want
}

/// The agent's pid for this phase, once `reported` comes in: the host
/// reports it first, before the agent runs, and only that one counts, so
/// nothing the agent sends as the run's session can point a later core at
/// another process.
pub fn pinned_pid(recorded: Option<u32>, reported: Option<u32>) -> Option<u32> {
    recorded.or(reported)
}

/// Stop the agent the last core's host started, if it still runs, so the
/// resumed session is the only one. Answers the pid stopped.
fn stop_left(spec: &Spec) -> Option<u32> {
    let pid = spec.agent_pid?;
    let command = terminals::platform::command_of(pid)?;
    if !runs(&command, &spec.program) {
        return None;
    }
    terminals::platform::kill_now(pid);
    Some(pid)
}

/// Apply `recovery` to run `id` inside `w`. Whether it changed.
fn apply_in(
    runner: &Runner,
    w: &mut Write<'_>,
    id: &str,
    recovery: &Recovery,
) -> Result<bool, RpcError> {
    if *recovery == Recovery::Leave {
        return Ok(false);
    }
    let mut run = store::find(w.conn(), id)?;
    let mut spec = store::spec(w.conn(), id)?;
    let stopped = stop_left(&spec);
    spec.agent_pid = None;
    run.phase = None;
    run.session = None;
    run.waiting_on.clear();
    let (kind, text) = match recovery {
        Recovery::Leave => return Ok(false),
        Recovery::Resume => {
            RESTARTED.clone_into(&mut spec.current);
            spec.restarted = true;
            run.pending = Some(Action::Resume);
            run.reason = None;
            (
                "system",
                "Dispatch restarted: resuming its agent's session".to_owned(),
            )
        }
        Recovery::Redo(state, action) => {
            run.state = *state;
            run.pending = Some(action.clone());
            run.reason = None;
            let what = match action {
                Action::Launch => "starting its agent again",
                Action::Check => "running its checks again",
                _ => "starting its review again",
            };
            ("system", format!("Dispatch restarted: {what}"))
        }
        Recovery::Interrupt(why) => {
            let reason = format!("Dispatch restarted and could not resume its agent: {why}");
            run.state = RunState::Interrupted;
            run.pending = None;
            run.reason = Some(reason.clone());
            ("error", reason)
        }
    };
    store::save_spec(w.conn(), id, &spec)?;
    run.updated_at_ms = kernel::now_ms();
    store::save(w.conn(), &run)?;
    w.emit("run.changed", &RunEvent { run })?;
    if let Some(pid) = stopped {
        let said = format!("stopped its agent left running by the last core (pid {pid})");
        runner.log_in(w, id, None, "system", &said, None)?;
    }
    runner.log_in(w, id, None, kind, &text, None)?;
    runner.poke();
    Ok(true)
}

/// A phase's terminal was lost (`terminal`): its holder is gone, with no
/// one to say how the phase ended. The run goes on where it was. Whether
/// it was a run's current phase.
pub(crate) fn lost_in(
    runner: &Runner,
    w: &mut Write<'_>,
    terminal: &str,
) -> Result<bool, RpcError> {
    let Some((id, phase)) = store::run_of_session(w.conn(), terminal)? else {
        return Ok(false);
    };
    let Some(run) = store::get(w.conn(), &id)? else {
        return Ok(false);
    };
    if run.session.as_deref() != Some(terminal) || run.phase != Some(phase) {
        return Ok(false);
    }
    let recovery = recovery(&run, None);
    apply_in(runner, w, &id, &recovery)?;
    Ok(recovery != Recovery::Leave)
}

/// When the core starts: every run that was live goes on where it was.
/// Answers the ids of those that changed.
pub fn orphans(runner: &Runner, kernel: &Kernel) -> Result<Vec<String>, RpcError> {
    let found: Vec<(String, Recovery)> = kernel.read(|c| {
        let mut found = Vec::new();
        for run in store::list(c)? {
            let terminal = match &run.session {
                Some(t) => terminals::store::get(c, t)?.map(|t| t.state),
                None => None,
            };
            found.push((run.id.clone(), recovery(&run, terminal)));
        }
        Ok(found)
    })?;
    let mut changed = Vec::new();
    for (id, recovery) in found {
        if kernel.write(|w| apply_in(runner, w, &id, &recovery))? {
            changed.push(id);
        }
    }
    Ok(changed)
}

/// What a run's host reported, inside `w`: its agent's process id, and
/// whether its agent did anything (`worked`), which proves a resumed
/// session resumed.
pub(crate) fn reported_in(
    w: &mut Write<'_>,
    id: &str,
    pid: Option<u32>,
    worked: bool,
) -> Result<(), RpcError> {
    if pid.is_none() && !worked {
        return Ok(());
    }
    let mut spec = store::spec(w.conn(), id)?;
    let before = (spec.agent_pid, spec.restarted);
    spec.agent_pid = pinned_pid(spec.agent_pid, pid);
    if worked {
        spec.restarted = false;
    }
    if (spec.agent_pid, spec.restarted) != before {
        store::save_spec(w.conn(), id, &spec)?;
    }
    Ok(())
}

/// Whether the phase ending now resumed the agent after a restart with
/// nothing done since; cleared, as the phase is over.
pub(crate) fn take_restarted(kernel: &Kernel, id: &str) -> Result<bool, RpcError> {
    kernel.write(|w| {
        let mut spec = store::spec(w.conn(), id)?;
        let restarted = spec.restarted;
        if restarted || spec.agent_pid.is_some() {
            spec.restarted = false;
            spec.agent_pid = None;
            store::save_spec(w.conn(), id, &spec)?;
        }
        Ok(restarted)
    })
}

/// A phase resumed after a restart ended. When it failed before its agent
/// did anything, its session could not be resumed: `run` is interrupted
/// instead of failed, keeping its task. Whether it was.
pub fn not_resumed(run: &mut Run, restarted: bool, said: Option<&str>) -> bool {
    if !restarted || run.state != RunState::Failed {
        return false;
    }
    run.state = RunState::Interrupted;
    run.pending = None;
    run.failure = None;
    run.reason = Some(format!(
        "Dispatch restarted and could not resume its agent: {}",
        said.map_or_else(|| "it failed at once".into(), crate::text::inline)
    ));
    true
}
