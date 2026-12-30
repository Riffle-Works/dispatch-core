//! What a run's checks came to, said: each step's outcome in the run's log,
//! the one that stopped them as evidence on the task, and a step that ran
//! out of time called timed out, not failed. A timed-out check runs once
//! more per head, by itself, once the machine is calm
//! ([`crate::verify_clock::run_again`]).

use kernel::rpc::RpcError;
use serde_json::json;

use crate::model::{Action, Check, Run};
use crate::pipeline::Ctx;
use crate::verify::Outcome;

/// Log each outcome, and keep the one that stopped the checks as evidence on
/// the task, unless the checks run `again`. That outcome, when there is one.
pub(crate) fn report(
    cx: &Ctx<'_>,
    run: &Run,
    outcomes: &[Outcome],
    again: bool,
) -> Result<Option<Outcome>, RpcError> {
    for o in outcomes {
        let text = if o.ok {
            format!("passed {}: {}", o.name, o.command)
        } else if o.timed_out {
            format!("timed out {}: {}\n{}", o.name, o.command, o.output)
        } else {
            let exit = o
                .code
                .map_or_else(|| "stopped".to_owned(), |c| format!("exit {c}"));
            format!("failed {}: {} ({exit})\n{}", o.name, o.command, o.output)
        };
        cx.log(&run.id, "verify", &text)?;
    }
    let stopped = outcomes.iter().find(|o| !o.ok).cloned();
    if let Some(o) = stopped.as_ref().filter(|_| !again) {
        let entry = json!({ "type": "verify", "run": run.id, "step": o.name, "command": o.command,
                            "exitCode": o.code, "ok": false, "timedOut": o.timed_out,
                            "output": o.output });
        let _ = cx.op(
            "task.append",
            json!({ "project": run.project, "id": run.task, "kind": "evidence", "entry": entry }),
        );
    }
    Ok(stopped)
}

/// The run's record of `o`.
pub(crate) fn check(o: &Outcome) -> Check {
    Check {
        name: o.name.clone(),
        command: o.command.clone(),
        ok: o.ok,
        timed_out: o.timed_out,
        output: if o.ok {
            String::new()
        } else {
            o.output.clone()
        },
    }
}

/// Why the checks did not pass, given the step `o` that stopped them.
pub(crate) fn reason(o: &Outcome) -> String {
    if o.timed_out {
        format!(
            "check `{}` timed out, and again when run by itself: it was stopped by its time \
             limit (`timeoutMinutes`)",
            o.name
        )
    } else {
        format!("check `{}` failed", o.name)
    }
}

/// A check timed out at `head`: keep what was seen and run the checks again,
/// once, when the machine is calm and a slot is free.
pub(crate) fn run_again(
    cx: &Ctx<'_>,
    run: &Run,
    checks: Vec<Check>,
    head: &str,
) -> Result<(), RpcError> {
    let step = checks
        .iter()
        .find(|c| c.timed_out)
        .map_or_else(String::new, |c| c.name.clone());
    let why = format!("check `{step}` timed out: it runs again by itself once the machine is calm");
    let (_, still) = cx.runner.update(cx.kernel, &run.id, |r| {
        if !crate::aside::is_checking(r) {
            return Ok(false);
        }
        r.checks = checks;
        r.check_retried = Some(head.to_owned());
        r.pending = Some(Action::Check);
        r.reason = Some(why.clone());
        Ok(true)
    })?;
    if !still {
        return Ok(());
    }
    cx.runner.poke();
    cx.log(&run.id, "system", &why)
}
