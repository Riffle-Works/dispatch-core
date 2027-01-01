//! Waiting for room: a run's checks wait for a check slot, and its start
//! and checks wait while the machine is busy (the check slots' busy mark).
//! What waits stays pending on the run itself; nothing running is touched.

use kernel::Kernel;
use kernel::rpc::RpcError;

use crate::model::{Action, Phase, Run, RunState};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::slots::{MACHINE_BUSY, WAITING, busy_reason};

/// Do `action` again on the next pass, giving `reason`; logged once per wait.
pub(crate) fn wait(cx: &Ctx<'_>, run: &Run, action: &Action, reason: &str) -> Result<(), RpcError> {
    let kind = if reason.starts_with(MACHINE_BUSY) {
        MACHINE_BUSY
    } else {
        WAITING
    };
    let first = !run.reason.as_deref().is_some_and(|r| r.starts_with(kind));
    let (_, waits) = cx.runner.update(cx.kernel, &run.id, |r| {
        // Stopped meanwhile: what ends it stays pending.
        if r.state.is_over() {
            return Ok(false);
        }
        r.pending = Some(action.clone());
        r.reason = Some(reason.to_owned());
        Ok(true)
    })?;
    if first && waits {
        cx.log(&run.id, "system", reason)?;
    }
    Ok(())
}

/// Hold a new run's start while the machine is busy (`why`): its agent starts
/// once there is room.
pub(crate) fn hold_start(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    why: &str,
) -> Result<Run, RpcError> {
    let reason = busy_reason(why);
    let (run, held) = runner.update(kernel, id, |r| {
        // Stopped meanwhile: what ends it stays pending.
        if r.state.is_over() {
            return Ok(false);
        }
        r.pending = Some(Action::Launch);
        r.reason = Some(reason.clone());
        Ok(true)
    })?;
    if !held {
        return Ok(run);
    }
    runner.log(
        kernel,
        id,
        "system",
        &format!("{reason}: it starts once there is room"),
    )?;
    Ok(run)
}

/// Start a held run's agent, or keep holding it while the machine is busy.
pub(crate) fn launch(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    if run.state != RunState::Starting {
        return Ok(());
    }
    let now = kernel::now_ms();
    if let Some(why) = cx.runner.check_slots.busy(now) {
        return wait(cx, run, &Action::Launch, &busy_reason(&why));
    }
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.reason = None;
        r.launched_at_ms = Some(now);
        Ok(())
    })?;
    cx.log(
        &run.id,
        "system",
        "the machine has room: starting the agent",
    )?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Work)?;
    Ok(())
}
