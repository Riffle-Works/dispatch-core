//! When the core starts: runs whose host is gone. A run's phase is hosted
//! by `run-host` in a held terminal; when the core finds that terminal gone
//! (or never recorded, because the last core died before it could), no one
//! will ever report for the run, so it fails and gives its task back.

use kernel::Kernel;
use kernel::rpc::RpcError;
use terminals::store::State;

use crate::model::{Action, Run, RunState};
use crate::runtime::Runner;
use crate::store;

/// Why a run fails when its host was gone at start.
pub const GONE: &str = "its run-host was gone when the core started";

/// Whether `run` is waiting on a host that is gone: it is in a phase, and
/// its terminal (`terminal`, as the store has it) is missing or ended.
pub fn host_gone(run: &Run, terminal: Option<State>) -> bool {
    let hosted = matches!(
        run.state,
        RunState::Starting
            | RunState::Working
            | RunState::Fixing
            | RunState::Reviewing
            | RunState::Browsing
    );
    hosted && !matches!(terminal, Some(State::Starting | State::Live))
}

/// Fail every run whose host is gone. Answers their ids.
pub fn orphans(runner: &Runner, kernel: &Kernel) -> Result<Vec<String>, RpcError> {
    let gone: Vec<Run> = kernel.read(|c| {
        let mut gone = Vec::new();
        for run in store::list(c)? {
            let terminal = match &run.session {
                Some(t) => terminals::store::get(c, t)?.map(|t| t.state),
                None => None,
            };
            if host_gone(&run, terminal) {
                gone.push(run);
            }
        }
        Ok(gone)
    })?;
    let mut failed = Vec::new();
    for run in gone {
        let (_, moved) = runner.update(kernel, &run.id, |r| {
            if r.state != run.state || r.session != run.session {
                return Ok(false);
            }
            r.state = RunState::Failed;
            r.phase = None;
            r.reason = Some(GONE.to_owned());
            r.pending = Some(Action::Release { why: GONE.into() });
            Ok(true)
        })?;
        if moved {
            runner.log(kernel, &run.id, "error", GONE)?;
            failed.push(run.id);
        }
    }
    if !failed.is_empty() {
        runner.poke();
    }
    Ok(failed)
}
