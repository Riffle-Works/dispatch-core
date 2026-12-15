//! `machine.status` and its event: whether this machine is too busy for
//! more work, why, and how many runs wait on it.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, event, method};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::machine_watch::{MachineStatus, Watch};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusParams {}

fn render(v: &Value) -> String {
    let waiting = v["waiting"].as_u64().unwrap_or(0);
    match v["why"].as_str() {
        Some(why) => format!("Busy: {why}. {waiting} run(s) waiting."),
        None => "Calm: runs start and check as usual.".into(),
    }
}

pub(crate) fn register(table: &mut MethodTable, watch: &Arc<Watch>) {
    table.add_event(event::<MachineStatus>(
        "machine.status",
        "This machine turned busy or calm. While busy, new runs wait to start and \
         checks wait for room; nothing running is stopped.",
        "Replace the machine's status with these fields.",
    ));
    let w = watch.clone();
    table.add(
        method(
            "machine.status",
            "Whether this machine is too busy for more work (memory pressure, CPU load, \
             swap growth, free disk), why, and how many runs wait on it.",
            move |ctx, _: StatusParams| Ok(w.status(ctx.kernel)),
        )
        .render(render)
        // A read anyone here may make: the Overseer says why work waits.
        .access(Access::Session),
    );
}
