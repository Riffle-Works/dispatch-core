//! The Overseer creating and dispatching work: `create-task`, `create-plan`
//! and `dispatch` (`start-run` is its old name). What each needs and how
//! it reads to the person deciding is decided here from values; carrying
//! one out (`doer`, `make_run`) creates through the project's line and
//! starts runs with `run.start`. None acts for everyone, so none needs the
//! lead.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::act::{ActParams, canonical};
use super::words::{self, one_line, plain, quoted};

const PRIORITIES: &[&str] = &["urgent", "high", "medium", "low", "none"];
/// The most tasks one plan makes.
const MAX_PLAN_TASKS: usize = 30;
pub const MAX_TITLE: usize = 200;
pub const MAX_BODY: usize = 20_000;

/// A task the Overseer creates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewTask {
    pub title: String,
    /// The description, in Markdown.
    pub body: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    pub priority: Option<String>,
    pub labels: Option<Vec<String>>,
    /// The milestone or task it belongs under.
    pub parent: Option<String>,
    /// Paths the work is expected to change; `dir/**` covers a folder.
    /// Advisory: they never stop or gate a run.
    pub writes: Option<Vec<String>>,
    /// Tasks it waits on: `task.next` holds it back until they are done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<Vec<String>>,
}

/// A plan's milestone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewMilestone {
    pub title: String,
    pub description: Option<String>,
}

/// One task of a plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PlanTask {
    pub title: String,
    pub description: Option<String>,
    pub acceptance_criteria: Option<Vec<String>>,
    /// The tasks it waits on, by their place in `tasks`.
    pub blocked_by_indices: Option<Vec<usize>>,
    /// `medium` when left out.
    pub priority: Option<String>,
    pub writes: Option<Vec<String>>,
}

/// A milestone with its child tasks, made with `plan.apply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewPlan {
    pub milestone: Option<NewMilestone>,
    pub tasks: Vec<PlanTask>,
}

/// Start runs on what was just made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DispatchSpec {
    /// `claude` (the default) or `codex`.
    pub agent: Option<String>,
    /// The model, for agents that take one.
    pub model: Option<String>,
    /// For a plan: which of its tasks, by their place in `tasks`. Left
    /// out, every task that waits on nothing.
    pub tasks: Option<Vec<usize>>,
}

/// Whether `kind` is one of these.
pub fn is_make(kind: &str) -> bool {
    matches!(kind, "create-task" | "create-plan" | "dispatch")
}

pub fn priority(value: Option<&str>) -> Result<(), String> {
    match value {
        Some(p) if !PRIORITIES.contains(&p) => Err(format!(
            "`priority` is one of {}, not `{p}`",
            PRIORITIES.join(", ")
        )),
        _ => Ok(()),
    }
}

pub fn paths(writes: Option<&Vec<String>>) -> Result<(), String> {
    let writes = writes.map_or(&[][..], Vec::as_slice);
    if writes.len() > 100 {
        return Err("at most 100 declared paths".into());
    }
    writes.iter().try_for_each(|w| words::path(w))
}

fn check_new_task(t: &NewTask) -> Result<(), String> {
    words::text("title", &t.title, MAX_TITLE)?;
    if let Some(body) = &t.body
        && body.chars().count() > MAX_BODY
    {
        return Err(format!("`body` is longer than {MAX_BODY} characters"));
    }
    priority(t.priority.as_deref())?;
    let labels = t.labels.as_deref().unwrap_or_default();
    if labels.len() > 20 {
        return Err("at most 20 labels".into());
    }
    labels.iter().try_for_each(|l| plain("labels", l))?;
    if let Some(parent) = &t.parent {
        plain("parent", parent)?;
    }
    let blockers = t.blocked_by.as_deref().unwrap_or_default();
    if blockers.len() > 20 {
        return Err("at most 20 tasks in `blockedBy`".into());
    }
    blockers.iter().try_for_each(|b| plain("blockedBy", b))?;
    paths(t.writes.as_ref())
}

/// The plan as `plan.apply` takes it, with the defaults filled in.
pub fn proposal(plan: &NewPlan) -> Value {
    let tasks: Vec<Value> = plan
        .tasks
        .iter()
        .map(|t| {
            json!({ "title": t.title, "description": t.description.clone().unwrap_or_default(),
                    "acceptanceCriteria": t.acceptance_criteria.clone().unwrap_or_default(),
                    "blockedByIndices": t.blocked_by_indices.clone().unwrap_or_default(),
                    "priority": t.priority.clone().unwrap_or_else(|| "medium".into()),
                    "writes": t.writes })
        })
        .collect();
    let mut out = json!({ "tasks": tasks });
    if let Some(m) = &plan.milestone {
        out["milestone"] =
            json!({ "title": m.title, "description": m.description.clone().unwrap_or_default() });
    }
    out
}

fn check_plan(plan: &NewPlan) -> Result<(), String> {
    if plan.tasks.is_empty() || plan.tasks.len() > MAX_PLAN_TASKS {
        return Err(format!(
            "a plan has 1 to {MAX_PLAN_TASKS} tasks, not {}",
            plan.tasks.len()
        ));
    }
    if let Some(m) = &plan.milestone {
        words::text("milestone.title", &m.title, MAX_TITLE)?;
    }
    for t in &plan.tasks {
        words::text("title", &t.title, MAX_TITLE)?;
        let long = t.description.as_deref().unwrap_or("").chars().count() > MAX_BODY
            || t.acceptance_criteria.iter().flatten().count() > 20;
        if long {
            return Err(format!("task {} says too much", quoted(&t.title)));
        }
        priority(t.priority.as_deref())?;
        paths(t.writes.as_ref())?;
    }
    runner::plan::validate(&proposal(plan)).map(|_| ())
}

fn check_dispatch(d: &DispatchSpec, plan_len: Option<usize>) -> Result<(), String> {
    for (what, value) in [("agent", &d.agent), ("model", &d.model)] {
        if let Some(v) = value {
            plain(what, v)?;
        }
    }
    match (&d.tasks, plan_len) {
        (Some(_), None) => Err("`dispatch.tasks` is for a plan".into()),
        (Some(picked), Some(n)) if picked.iter().any(|i| *i >= n) => {
            Err(format!("`dispatch.tasks` names a task past the plan's {n}"))
        }
        _ => Ok(()),
    }
}

/// Refuse a create or dispatch missing what it needs, or naming its
/// targets in a way the person deciding would not see as written.
pub fn check(p: &ActParams) -> Result<(), String> {
    match canonical(&p.kind) {
        "dispatch" => {
            plain("task", &p.task)?;
            if let Some(machine) = &p.on {
                plain("on", machine)?;
            }
            runner::start::context(p.context.as_deref()).map_err(|e| e.message)?;
            check_dispatch(
                &DispatchSpec {
                    agent: p.agent.clone(),
                    model: p.model.clone(),
                    tasks: None,
                },
                None,
            )
        }
        "create-task" => {
            let t = p.new_task.as_ref().ok_or("`create-task` needs `newTask`")?;
            check_new_task(t)?;
            p.dispatch
                .as_ref()
                .map_or(Ok(()), |d| check_dispatch(d, None))
        }
        "create-plan" => {
            let plan = p.plan.as_ref().ok_or("`create-plan` needs `plan`")?;
            check_plan(plan)?;
            p.dispatch
                .as_ref()
                .map_or(Ok(()), |d| check_dispatch(d, Some(plan.tasks.len())))
        }
        other => Err(format!("`{other}` does not create or dispatch")),
    }
}

/// The kinds of grant an action needs to go ahead without asking: its
/// own, and `dispatch` too when it starts runs.
pub fn kinds(p: &ActParams) -> Vec<&'static str> {
    let own = match canonical(&p.kind) {
        "create-task" => "create-task",
        "create-plan" => "create-plan",
        _ => return vec!["dispatch"],
    };
    if p.dispatch.is_some() {
        vec![own, "dispatch"]
    } else {
        vec![own]
    }
}

/// Whether the action always asks its person, whatever they granted: a
/// dispatch carrying the Overseer's own words for the run's prompt or sent
/// to another machine, a whole milestone's dispatch, a run's move, or a watch, whose
/// command runs as them.
pub fn always_asks(p: &ActParams) -> bool {
    p.kind == "watch"
        || p.kind == super::milestone_act::KIND
        || p.kind == super::move_act::KIND
        || (canonical(&p.kind) == "dispatch"
            && (p.context.as_deref().is_some_and(|c| !c.trim().is_empty()) || p.on.is_some()))
}

fn run_words(agent: Option<&str>, model: Option<&str>) -> String {
    let agent = one_line(agent.unwrap_or("claude"), 80);
    match model {
        Some(m) => format!("{agent} ({})", one_line(m, 80)),
        None => agent,
    }
}

/// Which of a plan's tasks to start runs on.
pub fn picked(plan: &NewPlan, d: &DispatchSpec) -> Vec<usize> {
    d.tasks.clone().unwrap_or_else(|| {
        plan.tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.blocked_by_indices
                    .as_deref()
                    .unwrap_or_default()
                    .is_empty()
            })
            .map(|(i, _)| i)
            .collect()
    })
}

/// What the Overseer asks to do, in words, for the gate's summary.
pub fn what(p: &ActParams) -> String {
    match canonical(&p.kind) {
        "create-task" => {
            let t = p.new_task.as_ref();
            let title = quoted(t.map_or("", |t| &t.title));
            let prio = t
                .and_then(|t| t.priority.as_deref())
                .map(|pr| format!(" (priority {pr})"))
                .unwrap_or_default();
            let run = p.dispatch.as_ref().map_or_else(String::new, |d| {
                format!(
                    " and start a {} run on it",
                    run_words(d.agent.as_deref(), d.model.as_deref())
                )
            });
            format!("create task {title}{prio}{run}")
        }
        "create-plan" => {
            let Some(plan) = &p.plan else {
                return "create a plan".into();
            };
            let titles: Vec<String> = plan.tasks.iter().map(|t| quoted(&t.title)).collect();
            let milestone = plan.milestone.as_ref().map_or_else(String::new, |m| {
                format!(" under milestone {}", quoted(&m.title))
            });
            let run = p.dispatch.as_ref().map_or_else(String::new, |d| {
                let which: Vec<String> = picked(plan, d)
                    .iter()
                    .map(|i| quoted(&plan.tasks[*i].title))
                    .collect();
                format!(
                    ", and start {} runs on {}",
                    run_words(d.agent.as_deref(), d.model.as_deref()),
                    which.join(", ")
                )
            });
            format!(
                "create a plan of {} tasks{milestone}: {}{run}",
                plan.tasks.len(),
                titles.join(", ")
            )
        }
        _ => {
            let told = p.context.as_deref().map_or_else(String::new, |c| {
                format!(", telling it \"{}\"", words::flat(c))
            });
            let there = p.on.as_deref().map_or_else(String::new, |m| {
                format!(
                    " on machine {}, in the project's own permission mode",
                    one_line(m, 80)
                )
            });
            format!(
                "start a {} run on {}{there}{told}",
                run_words(p.agent.as_deref(), p.model.as_deref()),
                one_line(&p.task, 80)
            )
        }
    }
}

#[cfg(test)]
mod tests;
