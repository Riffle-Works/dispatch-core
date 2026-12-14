//! `overseer.createTask`, `overseer.createPlan` and `overseer.dispatch`:
//! the Overseer making and dispatching work. Each is an action like
//! `overseer.act`'s, with its own inputs, so the agent's tools say exactly
//! what each takes; consent and gates are the same (`consent`).

use kernel::methods::{Access, MethodTable, method};
use schemars::JsonSchema;
use serde::Deserialize;

use super::act::ActParams;
use super::act_api::ask_to_act;
use super::make::{DispatchSpec, NewMilestone, NewTask, PlanTask};
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CreateTaskParams {
    /// The project: its id or name.
    project: String,
    title: String,
    /// The description, in Markdown.
    body: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    priority: Option<String>,
    labels: Option<Vec<String>>,
    /// The milestone or task it belongs under.
    parent: Option<String>,
    /// Paths the work is expected to change; `dir/**` covers a folder.
    /// Advisory: they never stop or gate a run.
    writes: Option<Vec<String>>,
    /// Tasks it waits on: `task.next` holds it back until they are done.
    blocked_by: Option<Vec<String>>,
    /// Start a run on it at once: `{agent, model}`.
    dispatch: Option<DispatchSpec>,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CreatePlanParams {
    /// The project: its id or name.
    project: String,
    /// The milestone the tasks go under.
    milestone: Option<NewMilestone>,
    /// The tasks, in order; `blockedByIndices` names earlier or later ones
    /// by their place here.
    tasks: Vec<PlanTask>,
    /// Start runs at once: `{agent, model, tasks}`, `tasks` by their place
    /// in `tasks` (every task that waits on nothing when left out).
    dispatch: Option<DispatchSpec>,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DispatchParams {
    /// The project: its id or name.
    project: String,
    task: String,
    /// `claude` (the default) or `codex`.
    agent: Option<String>,
    /// The model, for agents that take one.
    model: Option<String>,
    /// Extra instructions for the run, added to its opening prompt; they
    /// take precedence over the task's description.
    context: Option<String>,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

fn action(kind: &str, project: &str, why: Option<String>) -> ActParams {
    ActParams {
        why,
        ..ActParams::of(kind, project)
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "overseer.createTask",
            "Create a task, ready to work, and optionally dispatch a run on it.\n\nTaken at \
             once when its person is the one asking, or asked for it in their own words this \
             turn, or granted `create-task` (and `dispatch`, to start a run); otherwise it \
             waits on them through a gate: `queued`, not done.",
            move |ctx, p: CreateTaskParams| {
                let new_task = NewTask {
                    title: p.title,
                    body: p.body,
                    priority: p.priority,
                    labels: p.labels,
                    parent: p.parent,
                    writes: p.writes,
                    blocked_by: p.blocked_by,
                };
                let asked = ActParams {
                    new_task: Some(new_task),
                    dispatch: p.dispatch,
                    ..action("create-task", &p.project, p.why)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.createPlan",
            "Create a milestone with its child tasks (as `plan.apply` does), and optionally \
             dispatch runs on the first of them.\n\nTaken at once when its person is the one \
             asking, or asked for it in their own words this turn, or granted `create-plan` \
             (and `dispatch`, to start runs); otherwise it waits on them through a gate: \
             `queued`, not done.",
            move |ctx, p: CreatePlanParams| {
                let asked = ActParams {
                    plan: Some(super::make::NewPlan {
                        milestone: p.milestone,
                        tasks: p.tasks,
                    }),
                    dispatch: p.dispatch,
                    ..action("create-plan", &p.project, p.why)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.dispatch",
            "Dispatch a run on a task that exists.\n\nTaken at once when its person is the \
             one asking, or asked for it in their own words this turn, or granted `dispatch`; \
             otherwise it waits on them through a gate: `queued`, not done.",
            move |ctx, p: DispatchParams| {
                let asked = ActParams {
                    task: p.task,
                    agent: p.agent,
                    model: p.model,
                    context: p.context,
                    ..action("dispatch", &p.project, p.why)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
}
