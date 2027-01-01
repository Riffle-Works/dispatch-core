//! `run.findings`: each reviewed run's last findings, for a review queue.
//! A run's findings also travel on `run.changed`, in `run.findings`.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Run, RunState};
use crate::review::{Finding, GATE_REASON};
use crate::runtime::Runner;
use crate::store;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FindingsParams {
    /// Only this project's runs: its id, name or folder.
    pub project: Option<String>,
    /// Only this run.
    pub run: Option<String>,
    /// Include runs that are over.
    #[serde(default)]
    pub all: bool,
}

/// One reviewed run and what its last review found.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reviewed {
    pub run: String,
    pub project: String,
    pub task: String,
    pub round: u32,
    pub state: RunState,
    /// The review gate stopped it: it waits on the Overseer.
    pub gated: bool,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ReviewedList {
    pub runs: Vec<Reviewed>,
}

/// The reviewed runs among `runs`, newest first.
pub fn reviewed(runs: Vec<Run>, p: &FindingsParams, project: Option<&str>) -> ReviewedList {
    let mut out: Vec<(i64, Reviewed)> = runs
        .into_iter()
        .filter(|r| r.verdict.is_some())
        .filter(|r| p.run.as_ref().is_none_or(|id| &r.id == id))
        .filter(|r| p.all || p.run.is_some() || !r.state.is_over())
        .filter(|r| project.is_none_or(|id| r.project == id))
        .map(|r| {
            let gated = r.state == RunState::ChecksFailed
                && r.reason
                    .as_deref()
                    .is_some_and(|w| w.starts_with(GATE_REASON));
            (
                r.updated_at_ms,
                Reviewed {
                    run: r.id,
                    project: r.project,
                    task: r.task,
                    round: r.round,
                    state: r.state,
                    gated,
                    findings: r.findings,
                },
            )
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.run.cmp(&b.1.run)));
    ReviewedList {
        runs: out.into_iter().map(|(_, r)| r).collect(),
    }
}

fn render(v: &serde_json::Value) -> String {
    let lines: Vec<String> = v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let n = r["findings"].as_array().map_or(0, Vec::len);
            let gated = if r["gated"] == true { ", gated" } else { "" };
            format!(
                "{} {} round {}: {n} finding(s){gated}",
                r["run"].as_str().unwrap_or_default(),
                r["task"].as_str().unwrap_or_default(),
                r["round"]
            )
        })
        .collect();
    if lines.is_empty() {
        "No reviewed runs.".into()
    } else {
        lines.join("\n")
    }
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.findings",
            "List reviewed runs and their last review's findings, each citing its source \
             (spec section, decision, overlapping work or criterion): live runs unless --all.",
            move |ctx, p: FindingsParams| -> Result<ReviewedList, RpcError> {
                let project = match &p.project {
                    Some(key) => Some(crate::start::project(&r, ctx.kernel, key)?.id),
                    None => None,
                };
                let runs = ctx.kernel.read(store::list)?;
                Ok(reviewed(runs, &p, project.as_deref()))
            },
        )
        .access(Access::Session)
        .render(render),
    );
}
