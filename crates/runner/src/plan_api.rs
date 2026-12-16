//! `plan.apply`, `milestone.progress` and `milestone.land`.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, Caller, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::RunnerConfig;
use crate::plan::{self, Proposal};
use crate::runtime::Runner;
use crate::start::{project, text};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ApplyParams {
    /// The project: its id, name or folder.
    project: String,
    /// The plan: `{milestone?: {title, description}, tasks: [{title,
    /// description, acceptanceCriteria, blockedByIndices, priority, writes?,
    /// risk?}]}`, as a planner proposes it.
    proposal: Value,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Applied {
    /// The milestone created, when the plan named one.
    milestone: Option<String>,
    /// The tasks created, in the plan's order.
    tasks: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MilestoneParams {
    project: String,
    /// The milestone's task id.
    milestone: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Child {
    /// The project whose board it is on: a milestone holds tasks from
    /// other boards too.
    project: String,
    id: String,
    title: String,
    status: String,
    /// How far down the plan's dependencies it sits: 0 waits on nothing.
    wave: usize,
    /// Its status once done, else its latest run's state, else `waiting`.
    phase: String,
    run: Option<String>,
    /// Its status is a done one.
    done: bool,
    /// A milestone dispatch holds it, to start once its blockers are done.
    queued: bool,
    /// It changed since its person approved the dispatch: it waits on them
    /// (`milestone.approveTask`).
    held: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Progress {
    milestone: String,
    /// Its integration branch, `milestone/<id>`.
    branch: String,
    children: Vec<Child>,
    /// Its `milestone.dispatch`, when it had one.
    dispatch: Option<crate::milestone_dispatch::Shown>,
}

fn create(runner: &Runner, kernel: &Kernel, fields: &Value) -> Result<String, RpcError> {
    let made = runner.op(kernel, "task.create", fields.clone())?;
    Ok(made["task"]["id"].as_str().unwrap_or_default().to_owned())
}

fn apply(runner: &Runner, kernel: &Kernel, p: &ApplyParams) -> Result<Applied, RpcError> {
    let proposal: Proposal = plan::validate(&p.proposal).map_err(RpcError::invalid_params)?;
    let project = project(runner, kernel, &p.project)?;
    let config = RunnerConfig::read(std::path::Path::new(&project.path))?;
    let ready = config.statuses.roles.ready.clone();
    let milestone = proposal
        .milestone
        .as_ref()
        .map(|m| {
            create(
                runner,
                kernel,
                &json!({ "project": project.id, "title": m.title,
                "body": format!("## Description\n\n{}\n", m.description.trim()),
                "kind": "milestone", "status": ready }),
            )
        })
        .transpose()?;
    let mut ids: Vec<String> = Vec::new();
    for (i, t) in proposal.tasks.iter().enumerate() {
        // Earlier tasks exist already; later ones are wired once they do.
        let blocked: Vec<&String> = t
            .blocked_by_indices
            .iter()
            .filter(|d| **d < i)
            .map(|d| &ids[*d])
            .collect();
        let mut fields = json!({ "project": project.id, "title": t.title, "body": plan::body(t),
            "priority": t.priority, "status": ready, "blockedBy": blocked,
            "writes": t.writes.clone().unwrap_or_default() });
        if let Some(m) = &milestone {
            fields["parent"] = Value::from(m.clone());
        }
        if let Some(risk) = &t.risk {
            fields["fields"] = json!({ "risk": risk });
        }
        ids.push(create(runner, kernel, &fields)?);
    }
    for (i, t) in proposal.tasks.iter().enumerate() {
        if t.blocked_by_indices.iter().any(|d| *d > i) {
            let all: Vec<&String> = t.blocked_by_indices.iter().map(|d| &ids[*d]).collect();
            runner.op(
                kernel,
                "task.set",
                json!({ "project": project.id, "id": ids[i], "fields": { "blockedBy": all } }),
            )?;
        }
    }
    Ok(Applied {
        milestone,
        tasks: ids,
    })
}

fn progress(
    runner: &Runner,
    kernel: &Kernel,
    caller: Caller,
    p: &MilestoneParams,
) -> Result<Progress, RpcError> {
    let project = project(runner, kernel, &p.project)?;
    let config = RunnerConfig::read(std::path::Path::new(&project.path))?;
    // As the caller: only boards it may read show their children.
    let kids = crate::milestone::children(kernel, caller, &project.id, &p.milestone)?;
    let waves = crate::milestone_dispatch::waves(&kids);
    let queue = kernel.read(|c| crate::milestone_dispatch::queue(c, &project.id, &p.milestone))?;
    let runs = kernel.read(crate::store::list)?;
    // A child from another board is done by its own board's statuses.
    let mut configs = std::collections::BTreeMap::from([(project.id.clone(), config)]);
    for c in &kids {
        let on = c["project"].as_str().unwrap_or(&project.id);
        if !configs.contains_key(on) {
            let there = crate::start::project(runner, kernel, on)?;
            configs.insert(
                on.to_owned(),
                RunnerConfig::read(std::path::Path::new(&there.path))?,
            );
        }
    }
    let children = kids
        .iter()
        .zip(waves)
        .map(|(c, wave)| {
            let id = c["id"].as_str().unwrap_or_default();
            let status = text(c, "status");
            let run = runs.iter().rev().find(|r| r.task == id);
            let on = c["project"].as_str().unwrap_or(&project.id);
            let done = configs[on].statuses.is_done(status);
            Child {
                project: on.to_owned(),
                id: id.to_owned(),
                title: text(c, "title").to_owned(),
                status: status.to_owned(),
                wave,
                phase: crate::milestone::phase(done, status, run),
                run: run.map(|r| r.id.clone()),
                done,
                queued: queue.iter().any(|(t, s, _)| t == id && s == "queued"),
                held: queue.iter().any(|(t, s, _)| t == id && s == "changed"),
            }
        })
        .collect::<Vec<_>>();
    let wave = crate::milestone_dispatch::running_wave(children.iter().map(|c| (c.done, c.wave)));
    Ok(Progress {
        dispatch: crate::milestone_dispatch::shown(kernel, &project.id, &p.milestone, wave)?,
        branch: crate::milestone::branch(&p.milestone),
        milestone: p.milestone.clone(),
        children,
    })
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "plan.apply",
            "Create a plan's milestone and tasks.\n\nThe plan is checked first: every \
             field, dependency indices in range, no task waiting on itself, no cycle. \
             Tasks are created ready, under the milestone, with their declared files.",
            move |ctx, p: ApplyParams| apply(&r, ctx.kernel, &p),
        )
        .cli_fills(&["project"]),
    );
    let r = runner.clone();
    table.add(
        method(
            "milestone.progress",
            "Show a milestone's children: each one's wave and where it stands, and its \
             dispatch: whether it was dispatched and which wave is running.",
            move |ctx, p: MilestoneParams| progress(&r, ctx.kernel, ctx.caller, &p),
        )
        .positional(&["milestone"])
        .cli_fills(&["project"])
        .access(Access::Session),
    );
    let r = runner.clone();
    table.add(
        method(
            "milestone.land",
            "Land a finished milestone: open its one pull request from its branch into \
             the default branch.\n\nRefused while any child is not done. It opens on its \
             own once the last child lands; this opens it now, or answers the one it has. \
             With no GitHub and `landing.local: true`, its branch merges into the default \
             branch here as one merge commit instead.\n\nFrom the Overseer, the person's \
             policy for merges decides, as for `run.merge`.",
            move |ctx, p: MilestoneParams| {
                if ctx.caller.session_row().is_some() {
                    crate::land_api::by_overseer(
                        ctx,
                        json!({ "kind": "land", "project": p.project,
                                "milestone": p.milestone }),
                    )?;
                }
                let project = project(&r, ctx.kernel, &p.project)?;
                crate::start::terminals_blocking(|| {
                    crate::milestone::land(&r, ctx.kernel, &project, &p.milestone)
                })
            },
        )
        .positional(&["milestone"])
        .cli_fills(&["project"])
        .access(Access::Overseer),
    );
}
