//! `run.outcome`, and the wait behind `run.start`'s `wait`: a run's
//! outcome once it settles, gathered from the store and its task.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::outcome::{Outcome, build, settled};
use crate::runtime::Runner;
use crate::store;

/// The longest `run.outcome` holds a call.
pub const MAX_WAIT_MS: u64 = 50_000;
/// How often a held wait looks at the run again.
const LOOK: Duration = Duration::from_millis(250);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OutcomeParams {
    /// The run's id.
    run: String,
    /// Until the run settles, hold the call up to this long (50000 at most)
    /// instead of answering at once.
    wait_ms: Option<u64>,
}

/// The run's outcome as it stands.
pub fn outcome(runner: &Runner, kernel: &Kernel, id: &str) -> Result<Outcome, RpcError> {
    let (run, log) = kernel.read(|c| Ok((store::find(c, id)?, store::entries(c, id, 0)?)))?;
    let task = runner.op(
        kernel,
        "task.get",
        json!({ "project": run.project, "id": run.task }),
    );
    let records = task
        .ok()
        .and_then(|t| t["records"].as_array().cloned())
        .unwrap_or_default();
    Ok(build(&run, &log, &records))
}

/// Wait until the run settles, or `max` passes (`None`: no limit); then its
/// outcome.
pub fn settle(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    max: Option<Duration>,
) -> Result<Outcome, RpcError> {
    let deadline = max.map(|m| Instant::now() + m);
    crate::start::terminals_blocking(|| {
        loop {
            let state = kernel.read(|c| store::find(c, id))?.state;
            if settled(state) || deadline.is_some_and(|d| Instant::now() >= d) {
                return outcome(runner, kernel, id);
            }
            std::thread::sleep(LOOK);
        }
    })
}

/// An outcome's report, from its JSON.
pub fn rendered(v: &Value) -> Option<String> {
    let o: Outcome = serde_json::from_value(v.clone()).ok()?;
    Some(o.text())
}

fn render(v: &Value) -> String {
    rendered(v).unwrap_or_default()
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.outcome",
            "A run's outcome: where it stands, what it verified (the project's checks, \
             and the evidence and mutation tests its agent recorded) and its agent's last \
             summary, so its dispatcher can review it without reading the transcript.",
            move |ctx, p: OutcomeParams| {
                let max = p
                    .wait_ms
                    .map(|ms| Duration::from_millis(ms.min(MAX_WAIT_MS)));
                match max {
                    Some(m) => settle(&r, ctx.kernel, &p.run, Some(m)),
                    None => outcome(&r, ctx.kernel, &p.run),
                }
            },
        )
        .positional(&["run"])
        .render(render)
        .access(Access::Session),
    );
}
