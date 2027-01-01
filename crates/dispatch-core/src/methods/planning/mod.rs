//! Planning methods: what the app's planning view (My week, Allocation,
//! Projects, Timeline, the dependency Graph) shows, worked out by the
//! `planning` crate from a project's board and its `.dispatch/config.yml`.
//!
//! Every read is session tier, so a run's agent and the Overseer can see
//! what is at risk; `planning.allocate`, the one method that writes, is the
//! operator's. Planning only informs: nothing here refuses a change.

mod apply;
mod load;
mod names;
mod render;
#[cfg(test)]
mod tests;
mod types;

use std::collections::BTreeSet;

use kernel::methods::{Access, MethodDef, MethodTable, method};
use kernel::rpc::RpcError;
use planning::allocation::{Allocation, Ready, allocate};
use planning::assess::{assess_all, compare_milestones};
use planning::audit::{Audit, Inputs, audit};
use planning::digest::{Digest, digest};
use planning::graph::{Graph, graph};
use planning::notices::notices;
use planning::order::projects_in_order;
use planning::timeline::{Timeline, timeline};
use planning::week::{Week, You, week};

pub use apply::{MIGRATIONS, run_daily};
use apply::{Runs, apply, runs};
use load::{Loaded, read};
use types::{
    AuditParams, ContainerParams, ContainerView, Containers, DayParams, DigestParams, GraphParams,
    MilestoneRubric, ProjectParams, Rubrics, RunsParams, SettingsView, WeekParams,
};

use crate::methods::task::board::Board;

/// A planning read: open to sessions; the CLI fills the project.
fn add(table: &mut MethodTable, def: MethodDef) {
    table.add(def.cli_fills(&["project"]).access(Access::Session));
}

/// The allocation and assessments of a loaded plan.
fn allocation_of(
    loaded: &Loaded,
) -> (
    std::collections::BTreeMap<String, planning::assess::Assessment>,
    Allocation,
) {
    let assessments = assess_all(&loaded.plan);
    let allocation = allocate(&loaded.plan, &assessments, &Ready(&loaded.ready));
    (assessments, allocation)
}

/// Add the planning methods and the run log's table.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    register_shape(table, board);
    register_people(table, board);
    register_risk(table, board);
}

/// Settings, containers, rubrics, the graph and the timeline.
fn register_shape(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "planning.settings",
            "The project's planning settings: capacity per person, watchers, the estimate \
             scale and its options, the daily allocation and the thresholds.\n\nRead from \
             `planning:` in `.dispatch/config.yml`; every key is optional.",
            move |ctx, p: ProjectParams| {
                let loaded = read(&b, ctx, &p.project, None)?;
                let settings = loaded.plan.settings;
                Ok(SettingsView {
                    estimate_options: settings.estimate_options(),
                    settings,
                })
            },
        ),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.progress",
            "Progress, dates and standing of each initiative, project and milestone: tasks \
             and points done and open, days left, on track or at risk and why, and each \
             project's next milestone.",
            move |ctx, p: ContainerParams| {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                containers(&loaded, p.id.as_deref())
            },
        )
        .positional(&["id"])
        .render(render::progress),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.rubric",
            "Each milestone against the rubric: a target date, a \"Done means\" line in its \
             body, a project lead and tasks. Allocation never skips past a milestone that \
             fails it.",
            move |ctx, p: ContainerParams| {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                rubrics(&loaded, p.id.as_deref())
            },
        )
        .positional(&["id"])
        .render(render::rubric),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.graph",
            "The dependency graph: every task and container as a node, `parent` and \
             `blockedBy` as edges, cycles among open work, and the layers open work can go \
             in.",
            move |ctx, p: GraphParams| -> Result<Graph, RpcError> {
                let loaded = read(&b, ctx, &p.project, None)?;
                Ok(graph(&loaded.plan, p.root.as_deref()))
            },
        )
        .positional(&["root"]),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.timeline",
            "The timeline: a window around today, a lane per open project grouped by \
             initiative, a bar per milestone with a span per task, and banners for missing \
             inputs.",
            move |ctx, p: DayParams| -> Result<Timeline, RpcError> {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                let (assessments, allocation) = allocation_of(&loaded);
                Ok(timeline(&loaded.plan, &assessments, &allocation))
            },
        ),
    );
}

/// The allocation, applying it, its runs, and My week.
fn register_people(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "planning.allocation",
            "Who works on what: each active project's next milestone's unassigned tasks for \
             its lead, why other projects get none, and each person's committed points \
             against their capacity.\n\nChanges nothing; `planning.allocate` applies it. \
             Capacity never stops an action: one that goes past it says so.",
            move |ctx, p: DayParams| -> Result<Allocation, RpcError> {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                Ok(allocation_of(&loaded).1)
            },
        )
        .render(render::allocation),
    );
    let b = board.clone();
    table.add(
        method(
            "planning.allocate",
            "Apply the allocation now: assign each planned task to its project's lead, move a \
             backlog task to ready, and comment why.\n\nA task someone changed since it was \
             planned is not overwritten and is reported failed. The run is logged \
             (`planning.runs`). With `allocation: daily` in the config the core does this \
             once a day on its own.",
            move |ctx, p: DayParams| {
                let project = Board::project(ctx, &p.project)?;
                let loaded = load::plan_of(&b, ctx, project, p.today.as_deref())?;
                apply(&b, ctx, &loaded, "manual")
            },
        )
        .cli_fills(&["project"])
        .render(render::run),
    );
    add(
        table,
        method(
            "planning.runs",
            "The allocation runs applied on this machine, newest first: by hand or daily, \
             each task given and each project's verdict.",
            move |ctx, p: RunsParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                Ok(Runs {
                    runs: ctx
                        .kernel
                        .read(|c| runs(c, &project.id, p.limit.unwrap_or(20)))?,
                })
            },
        ),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.week",
            "One person's week: their open tasks by milestone, in display order, which are \
             due this week, what the allocation gave them lately, and their capacity.\n\nYours \
             by default: you are the project's person whose Linear account is signed in here, or \
             who writes as this machine's user. A person's tasks count under every name the board \
             has for them.",
            move |ctx, p: WeekParams| -> Result<Week, RpcError> {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                let you = names::of_operator(&b, ctx, &loaded.project)?;
                let who = match p.person {
                    Some(asked) => names::of(&b, ctx, &loaded.project, asked)?,
                    None => you.clone(),
                };
                let badge = loaded.plan.settings.tuning.new_badge_days;
                let new_since = loaded
                    .plan
                    .now_ms
                    .saturating_sub(badge.saturating_mul(planning::dates::DAY_MS));
                let recent: BTreeSet<String> = ctx
                    .kernel
                    .read(|c| runs(c, &loaded.project.id, 50))?
                    .into_iter()
                    .filter(|r| r.at_ms >= new_since)
                    .flat_map(|r| r.items)
                    .filter(|i| i.outcome == "assigned" && who.names.contains(&i.assignee))
                    .map(|i| i.task)
                    .collect();
                let mut answer = week(
                    &loaded.plan,
                    &assess_all(&loaded.plan),
                    &who.person,
                    &who.names,
                    &recent,
                );
                answer.you = Some(You {
                    person: you.person,
                    names: you.names.into_iter().collect(),
                });
                Ok(answer)
            },
        )
        .positional(&["person"]),
    );
}

/// The daily digest and the planning audit.
fn register_risk(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "planning.digest",
            "The daily digest: what changed since a day ago (created, completed, canceled, \
             started, edited) and what is at risk now (milestones overdue, at risk, or due \
             soon while failing the rubric, and projects whose allocation is blocked), with \
             who should hear about each.",
            move |ctx, p: DigestParams| -> Result<Digest, RpcError> {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                let (assessments, allocation) = allocation_of(&loaded);
                let mut told = notices(&loaded.plan, &assessments, &allocation);
                if let Some(person) = &p.person {
                    told.retain(|n| n.recipients.contains(person));
                }
                let since = p
                    .since_ms
                    .unwrap_or(loaded.plan.now_ms.saturating_sub(planning::dates::DAY_MS));
                Ok(digest(&loaded.plan, told, since))
            },
        )
        .reads()
        .render(render::digest),
    );
    let b = board.clone();
    add(
        table,
        method(
            "planning.audit",
            "The planning audit: every way the plan is weaker than it looks. Slipping dates, \
             cycles, people past their capacity, chains of blocked work, dates past their \
             milestone's, projects with no lead or an invalid next milestone, missing \
             estimates and work in no milestone.",
            move |ctx, p: AuditParams| -> Result<Audit, RpcError> {
                let loaded = read(&b, ctx, &p.project, p.today.as_deref())?;
                let (assessments, allocation) = allocation_of(&loaded);
                let graph = graph(&loaded.plan, None);
                let mut found = audit(
                    &loaded.plan,
                    Inputs {
                        assessments: &assessments,
                        allocation: &allocation,
                        graph: &graph,
                    },
                );
                if let Some(kind) = &p.kind {
                    found
                        .warnings
                        .retain(|w| serde_json::to_value(w.kind).is_ok_and(|v| v == kind.as_str()));
                    found.counts.retain(|k, _| k == kind);
                }
                Ok(found)
            },
        )
        .reads()
        .render(render::audit),
    );
}

/// Every container (or the one asked for), in planning order.
fn containers(loaded: &Loaded, only: Option<&str>) -> Result<Containers, RpcError> {
    let plan = &loaded.plan;
    let assessments = assess_all(plan);
    let mut ordered: Vec<&planning::Item> = plan.of_kind("initiative").collect();
    ordered.extend(projects_in_order(plan));
    let mut milestones: Vec<&planning::Item> = plan.of_kind("milestone").collect();
    milestones.sort_by(|a, b| compare_milestones(plan, &assessments)(a, b));
    ordered.extend(milestones);
    if let Some(id) = only {
        ordered.retain(|i| i.id == id);
        if ordered.is_empty() {
            return Err(RpcError::not_found(format!(
                "no initiative, project or milestone `{id}`"
            )));
        }
    }
    let containers = ordered
        .into_iter()
        .filter_map(|i| {
            assessments.get(&i.id).map(|a| ContainerView {
                id: i.id.clone(),
                kind: i.kind.clone(),
                title: i.title.clone(),
                status: i.status.clone(),
                state: i.state.clone(),
                lead: i.assignee.clone(),
                project: i.project.clone(),
                initiative: i.initiative.clone(),
                start: i.start.clone(),
                due: i.due.clone(),
                assessment: a.clone(),
            })
        })
        .collect();
    Ok(Containers {
        today: plan.today.clone(),
        containers,
    })
}

/// Every milestone's rubric (or the one asked for), in display order.
fn rubrics(loaded: &Loaded, only: Option<&str>) -> Result<Rubrics, RpcError> {
    let plan = &loaded.plan;
    let assessments = assess_all(plan);
    let mut milestones: Vec<&planning::Item> = plan
        .of_kind("milestone")
        .filter(|m| only.is_none_or(|id| m.id == id))
        .collect();
    if let Some(id) = only.filter(|_| milestones.is_empty()) {
        return Err(RpcError::not_found(format!("no milestone `{id}`")));
    }
    milestones.sort_by(|a, b| compare_milestones(plan, &assessments)(a, b));
    let milestones = milestones
        .into_iter()
        .filter_map(|m| {
            let a = assessments.get(&m.id)?;
            Some(MilestoneRubric {
                id: m.id.clone(),
                title: m.title.clone(),
                project: m.project.clone(),
                due: m.due.clone(),
                status: a.status,
                rubric: a.rubric.clone()?,
            })
        })
        .collect();
    Ok(Rubrics {
        today: plan.today.clone(),
        milestones,
    })
}
