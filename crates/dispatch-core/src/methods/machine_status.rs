//! `machine.status` and its event: whether this machine is too busy for
//! more work, why, how many runs wait on it, and the cloud machines that
//! could take that work. `machine.pace.get` and `machine.pace.set`: the
//! thresholds that decide it, or turning it off.

use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use runner::pace::{self, Change};
use runner::pressure::Thresholds;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::links::Links;
use crate::machine_watch::{MachineStatus, Watch};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusParams {}

/// The machine's status, with where its waiting work could go.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct WithCloud {
    #[serde(flatten)]
    status: MachineStatus,
    /// Cloud machines (`cloud add`) whose core answers now.
    cloud: Vec<String>,
    /// While busy with runs waiting and a cloud machine up: what to offer
    /// the person. Nothing moves without their yes.
    #[serde(skip_serializing_if = "Option::is_none")]
    offer: Option<String>,
}

/// What to offer: only while busy, with work waiting, and somewhere to send it.
pub fn offer(busy: bool, waiting: usize, cloud_up: &[String]) -> Option<String> {
    let machine = cloud_up.first().filter(|_| busy && waiting > 0)?;
    Some(format!(
        "{waiting} run(s) wait for this machine. Offer to run new work on `{machine}` \
         instead (`run start <task> --on {machine}`); start nothing there without a yes."
    ))
}

/// Cloud machines whose link is up, by name.
fn cloud_up(ctx: &Ctx<'_>, links: &Links) -> Result<Vec<String>, RpcError> {
    let names: Vec<String> = ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT name FROM machines WHERE cloud IS NOT NULL ORDER BY name")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    Ok(names
        .into_iter()
        .filter(|n| links.status(n).state == "up")
        .collect())
}

fn render(v: &Value) -> String {
    let waiting = v["waiting"].as_u64().unwrap_or(0);
    let text: String = match v["why"].as_str() {
        Some(why) => format!("Busy: {why}. {waiting} run(s) waiting."),
        None if v["pace"]["on"] == false => {
            "Not judged: `machine pace --on` turns it back on.".into()
        }
        None => "Calm: runs start and check as usual.".into(),
    };
    match v["cloud"]
        .as_array()
        .and_then(|c| c.first())
        .and_then(Value::as_str)
    {
        Some(m) if v["offer"].is_string() => {
            format!("{text} `{m}` can take new runs: `run start <task> --on {m}`.")
        }
        _ => text,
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

pub(crate) fn register(table: &mut MethodTable, watch: &Arc<Watch>, links: &Arc<Links>) {
    table.add_event(event::<MachineStatus>(
        "machine.status",
        "This machine turned busy or calm. While busy, new runs wait to start and \
         checks wait for room; nothing running is stopped.",
        "Replace the machine's status with these fields.",
    ));
    let (w, l) = (watch.clone(), links.clone());
    table.add(
        method(
            "machine.status",
            "Whether this machine is too busy for more work (memory pressure, CPU load, \
             swap growth, free disk), why, how many runs wait on it, and which cloud \
             machines could take new runs.",
            move |ctx, _: StatusParams| {
                let status = w.status(ctx.kernel);
                let cloud = cloud_up(ctx, &l)?;
                let offer = offer(status.busy, status.waiting, &cloud);
                Ok(WithCloud {
                    status,
                    cloud,
                    offer,
                })
            },
        )
        .reads()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cloud_is_offered_only_when_busy_with_work_waiting_and_a_machine_up() {
        let up = ["cloud".to_owned()];
        let said = offer(true, 2, &up).unwrap();
        assert!(
            said.contains("--on cloud") && said.contains("without a yes"),
            "{said}"
        );
        assert_eq!(offer(false, 2, &up), None, "calm");
        assert_eq!(offer(true, 0, &up), None, "nothing waits");
        assert_eq!(offer(true, 2, &[]), None, "no cloud machine up");
    }
}
