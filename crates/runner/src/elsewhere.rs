//! Runs on your other machines, for `run.list --everywhere`: each reachable
//! machine's runs marked with its name, and for a machine out of reach its
//! runs as last seen, marked unreachable, never failed.

use std::collections::BTreeMap;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::model::Run;
use crate::runtime::Runner;

/// Each machine's runs as last seen, by machine name.
pub type Seen = BTreeMap<String, Vec<Run>>;

/// A machine whose runs could not be asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Unreachable {
    pub machine: String,
    /// Why, as its link or its answer said.
    pub error: String,
    /// Since when it is out of reach, as its link reported it.
    pub since_ms: i64,
}

/// What asking one machine for its runs came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Reached {
    Runs(Vec<Run>),
    Unreachable { error: String, since_ms: i64 },
}

/// One machine's runs to show, given what asking it came to; keeps `seen`.
pub fn merge(machine: &str, reached: Reached, seen: &mut Seen) -> (Vec<Run>, Option<Unreachable>) {
    match reached {
        Reached::Runs(mut runs) => {
            for run in &mut runs {
                run.machine = Some(machine.to_owned());
                run.unreachable_since_ms = None;
            }
            seen.insert(machine.to_owned(), runs.clone());
            (runs, None)
        }
        Reached::Unreachable { error, since_ms } => {
            let mut runs = seen.get(machine).cloned().unwrap_or_default();
            for run in &mut runs {
                run.unreachable_since_ms = Some(since_ms);
            }
            let why = Unreachable {
                machine: machine.to_owned(),
                error,
                since_ms,
            };
            (runs, Some(why))
        }
    }
}

/// Ask one linked machine for its runs. `project` is passed by name, which
/// each core resolves to its own project.
fn ask(runner: &Runner, kernel: &Kernel, m: &Value, all: bool, project: Option<&str>) -> Reached {
    let status = &m["status"];
    let since_ms = status["sinceMs"].as_i64().unwrap_or_else(kernel::now_ms);
    if status["state"] != "up" {
        let error = status["error"]
            .as_str()
            .map_or_else(|| format!("its link is {}", status["state"]), str::to_owned);
        return Reached::Unreachable { error, since_ms };
    }
    let mut params = json!({ "all": all });
    if let Some(name) = project {
        params["project"] = Value::from(name);
    }
    let call = json!({ "machine": m["name"], "method": "run.list", "params": params });
    match runner.op(kernel, "machine.call", call) {
        Ok(v) => Reached::Runs(serde_json::from_value(v["runs"].clone()).unwrap_or_default()),
        // That core has no such project: none of its runs are in it.
        Err(e) if e.kind == ErrorKind::NotFound => Reached::Runs(Vec::new()),
        Err(e) => Reached::Unreachable {
            error: e.message,
            since_ms: kernel::now_ms(),
        },
    }
}

/// Every linked core's runs (servers hold none), and the machines out of reach.
pub fn gather(
    runner: &Runner,
    kernel: &Kernel,
    all: bool,
    project: Option<&str>,
) -> Result<(Vec<Run>, Vec<Unreachable>), RpcError> {
    let machines = match runner.op(kernel, "machine.list", json!({})) {
        Ok(v) => v["machines"].as_array().cloned().unwrap_or_default(),
        Err(e) if e.kind == ErrorKind::MethodNotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let (mut runs, mut unreachable) = (Vec::new(), Vec::new());
    for m in machines.iter().filter(|m| m["server"].is_null()) {
        let name = m["name"].as_str().unwrap_or_default();
        let reached = ask(runner, kernel, m, all, project);
        let mut seen = runner
            .seen_elsewhere
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (theirs, why) = merge(name, reached, &mut seen);
        runs.extend(theirs.into_iter().filter(|r| all || !r.state.is_over()));
        unreachable.extend(why);
    }
    Ok((runs, unreachable))
}
