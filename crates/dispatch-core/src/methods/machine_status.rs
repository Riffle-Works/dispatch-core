//! `machine.status` and its event: whether this machine is too busy for
//! more work, why, and how many runs wait on it. `machine.pace.get` and
//! `machine.pace.set`: the thresholds that decide it, or turning it off.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, event, method};
use kernel::rpc::RpcError;
use runner::pace::{self, Change};
use runner::pressure::Thresholds;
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
        None if v["pace"]["on"] == false => {
            "Not judged: `machine pace --on` turns it back on.".into()
        }
        None => "Calm: runs start and check as usual.".into(),
    }
}

/// The thresholds, one line each: where busy starts and where it ends.
fn render_pace(v: &Value) -> String {
    let n = |k: &str| v[k].to_string();
    let memory = match v["memory"].as_str() {
        Some("critical") => "critical only",
        _ => "warn or critical",
    };
    format!(
        "Judging the machine: {}\n\
         Load per core:      busy at {}, calm under {}\n\
         Swap growth MB/min: busy at {}, calm under {}\n\
         Free disk MB:       busy under {}, calm at {}\n\
         Memory pressure:    {memory}",
        if v["on"] == false { "off" } else { "on" },
        n("loadBusy"),
        n("loadCalm"),
        n("swapBusyMbPerMin"),
        n("swapCalmMbPerMin"),
        n("diskBusyMb"),
        n("diskCalmMb"),
    )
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
    table.add_migrations(pace::MIGRATIONS);
    table.add(
        method(
            "machine.pace.get",
            "The thresholds that make this machine busy: load per core, swap growth \
             (MB a minute) and free disk (MB), each where busy starts and the calm mark \
             it must cross to end; which memory pressure counts; and whether it is \
             judged at all.",
            |ctx, _: StatusParams| ctx.kernel.read(pace::read),
        )
        .render(render_pace)
        .access(Access::Session),
    );
    table.add(
        method(
            "machine.pace.set",
            "Change the thresholds that make this machine busy; each one given replaces \
             the stored one, and the next sample uses them. A busy mark given alone \
             brings its calm mark at today's ratio. `off` stops judging, `on` starts \
             again, `reset` goes back to the defaults.",
            |ctx, change: Change| -> Result<Thresholds, RpcError> {
                ctx.kernel.write(|w| {
                    let next = pace::read(w.conn())?.with(&change)?;
                    pace::write(w.conn(), &next)?;
                    Ok(next)
                })
            },
        )
        .render(render_pace),
    );
}
