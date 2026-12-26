//! A run whose agent never starts. A run is `starting` until its agent
//! first says something (`run.report`); one that says nothing for
//! [`START_WAIT`] is flagged, on the run and on its task, instead of
//! looking like work in progress. Deciding (`stalled`, `started`) takes
//! values and returns values; `sweep` does the IO.

use std::time::Duration;

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::json;

use crate::model::{Run, RunState};
use crate::runtime::Runner;
use crate::store;

/// How long a run's agent may take to say its first word.
pub const START_WAIT: Duration = Duration::from_mins(2);

/// What a run whose agent did not start says.
pub const STALLED: &str = "stalled: the agent did not start";

/// [`START_WAIT`], or `DISPATCH_AGENT_START_WAIT_MS` when set (tests).
pub fn start_wait_from_env() -> Duration {
    std::env::var("DISPATCH_AGENT_START_WAIT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(START_WAIT, Duration::from_millis)
}

/// Whether `run`'s agent has said nothing for `wait` since it was
/// dispatched (or launched, when that waited), and the run does not say so yet.
pub fn stalled(run: &Run, now_ms: i64, wait: Duration) -> bool {
    let since = run.launched_at_ms.unwrap_or(run.created_at_ms);
    let waited = now_ms.saturating_sub(since);
    run.state == RunState::Starting
        && run.session.is_some()
        && run.reason.as_deref() != Some(STALLED)
        && u128::try_from(waited).unwrap_or(0) >= wait.as_millis()
}

/// The agent said something: a starting run is working, and no longer
/// stalled.
pub fn started(run: &mut Run) {
    if run.state != RunState::Starting {
        return;
    }
    run.state = RunState::Working;
    if run.reason.as_deref() == Some(STALLED) {
        run.reason = None;
    }
}

/// Flag every run whose agent has not started in time, once: its reason,
/// its log and its task say so.
pub fn sweep(runner: &Runner, kernel: &Kernel) -> Result<(), RpcError> {
    let wait = start_wait_from_env();
    let now = kernel::now_ms();
    for run in kernel.read(store::unfinished)? {
        if !stalled(&run, now, wait) {
            continue;
        }
        let (run, flagged) = runner.update(kernel, &run.id, |r| {
            let flag = stalled(r, now, wait);
            if flag {
                r.reason = Some(STALLED.to_owned());
            }
            Ok(flag)
        })?;
        if !flagged {
            continue;
        }
        let seconds = wait.as_secs();
        let terminal = run.session.as_deref().unwrap_or("?");
        runner.log(
            kernel,
            &run.id,
            "error",
            &format!("{STALLED}: it said nothing in {seconds}s; its terminal {terminal} shows why"),
        )?;
        let _ = runner.op(
            kernel,
            "task.comment",
            json!({ "project": run.project, "id": run.task,
                    "text": format!(
                        "Run {} {STALLED}: it said nothing in {seconds}s (terminal {terminal}).",
                        run.id
                    ) }),
        );
    }
    Ok(())
}
