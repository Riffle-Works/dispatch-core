//! Carrying out what `make` checked: creating a plan through `plan.apply`
//! and starting runs with `run.start`, as the operator in process.

use std::collections::BTreeSet;

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use runner::model::ContextFrom;
use serde_json::json;

use super::act::{ActParams, Outcome};
use super::make::{DispatchSpec, picked, proposal};

fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

/// Start a run on a task; its id. `from` says whose `context` it is.
pub fn start_run(
    kernel: &Kernel,
    project: &str,
    task: &str,
    agent: Option<&str>,
    model: Option<&str>,
    context: Option<&str>,
    from: ContextFrom,
) -> Result<String, RpcError> {
    start_run_on(kernel, project, task, (agent, model, context), from, None)
}

/// The same, on another machine when `on` names one.
pub fn start_run_on(
    kernel: &Kernel,
    project: &str,
    task: &str,
    (agent, model, context): (Option<&str>, Option<&str>, Option<&str>),
    from: ContextFrom,
    on: Option<&str>,
) -> Result<String, RpcError> {
    let mut params = json!({ "project": project, "task": task, "agent": agent,
                             "model": model, "context": context, "contextFrom": from });
    if let Some(machine) = on {
        params["on"] = json!(machine);
    }
    let run = kernel.call(operator(), "run.start", params)?;
    Ok(run["id"].as_str().unwrap_or("?").to_owned())
}

/// Start runs on `tasks`, saying how each went.
fn start_runs(
    kernel: &Kernel,
    project: &str,
    tasks: &[String],
    d: &DispatchSpec,
    out: &mut Outcome,
) {
    for task in tasks {
        let said = match start_run(
            kernel,
            project,
            task,
            d.agent.as_deref(),
            d.model.as_deref(),
            None,
            ContextFrom::Overseer,
        ) {
            Ok(run) => {
                let said = format!("; started a run on {task}");
                out.runs.push(run);
                said
            }
            Err(err) => format!("; no run started on {task}: {}", err.message),
        };
        out.text.push_str(&said);
    }
}

/// Create the plan's milestone and tasks, then start the runs it asks for.
pub fn create_plan(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let plan = p
        .plan
        .as_ref()
        .ok_or_else(|| RpcError::invalid_params("`create-plan` needs `plan`"))?;
    let made = kernel.call(
        operator(),
        "plan.apply",
        json!({ "project": p.project, "proposal": proposal(plan) }),
    )?;
    let tasks: Vec<String> = made["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str().map(str::to_owned))
        .collect();
    let mut out = Outcome {
        text: match made["milestone"].as_str() {
            Some(m) => format!("created milestone {m} with {}", tasks.join(", ")),
            None => format!("created {}", tasks.join(", ")),
        },
        tasks: made["milestone"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .chain(tasks.iter().cloned())
            .collect(),
        runs: Vec::new(),
    };
    if let Some(d) = &p.dispatch {
        let wanted: BTreeSet<usize> = picked(plan, d).into_iter().collect();
        let chosen: Vec<String> = wanted
            .iter()
            .filter_map(|i| tasks.get(*i).cloned())
            .collect();
        start_runs(kernel, &p.project, &chosen, d, &mut out);
    }
    Ok(out)
}

/// After a task is created: start the run it asks for.
pub fn then_dispatch(kernel: &Kernel, p: &ActParams, task: &str, out: &mut Outcome) {
    if let Some(d) = &p.dispatch {
        start_runs(kernel, &p.project, &[task.to_owned()], d, out);
    }
}
