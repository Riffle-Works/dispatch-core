//! Applying the allocation, by hand (`planning.allocate`) or once a day on
//! the core's timer for projects whose config says `allocation: daily`.
//! Each task is assigned through `task.set` against the revs the plan read,
//! so a change someone made since is not overwritten (that task fails and
//! says why), and gets a comment saying why it is theirs. Every applied run
//! is logged in the machine database.

use std::collections::BTreeMap;
use std::path::Path;

use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use planning::Settings;
use planning::allocation::{self, Allocation, Ready};
use planning::assess::assess_all;
use planning::settings::AllocationMode;
use rusqlite::{Connection, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::load::{Loaded, plan_of};
use crate::homes::project_config;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "planning/0001-runs",
    sql: "CREATE TABLE planning_runs (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          project TEXT NOT NULL,
          at_ms INTEGER NOT NULL,
          day TEXT NOT NULL,
          trigger TEXT NOT NULL,
          run TEXT NOT NULL
      );",
}];

/// One task the run gave someone, or failed to.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunItem {
    pub task: String,
    pub title: String,
    pub project: String,
    pub milestone: String,
    pub assignee: String,
    pub from_status: String,
    pub to_status: Option<String>,
    /// `assigned` or `failed`.
    pub outcome: String,
    /// Why it failed.
    pub note: Option<String>,
}

/// One project's verdict in the run.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunProject {
    pub project: String,
    pub title: String,
    /// The allocation's outcome (`allocate`, `blocked`, …).
    pub outcome: String,
    /// Why it is blocked, in words.
    pub reason: Option<String>,
    pub skipped: usize,
}

/// An applied allocation, as logged.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: i64,
    pub project: String,
    pub at_ms: i64,
    pub day: String,
    /// `manual` or `daily`.
    pub trigger: String,
    pub items: Vec<RunItem>,
    pub projects: Vec<RunProject>,
    pub assigned: usize,
    pub failed: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Runs {
    pub runs: Vec<Run>,
}

fn word<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Each field's rev, by task, for the fields the allocation writes.
fn revs(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
) -> Result<BTreeMap<String, Value>, RpcError> {
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            Ok(state
                .tasks
                .iter()
                .map(|(id, t)| {
                    let rev = |f: &str| t.fields.get(f).map_or(0, |s| s.rev);
                    (
                        id.clone(),
                        json!({ "assignee": rev("assignee"), "status": rev("status") }),
                    )
                })
                .collect())
        })
    })
}

/// Assign one action's task and say why; the failure, if any, in words.
fn assign(
    ctx: &Ctx<'_>,
    loaded: &Loaded,
    action: &allocation::Action,
    base: Option<&Value>,
) -> Option<String> {
    let mut set = json!({
        "project": loaded.project.id,
        "id": action.task,
        "assignee": action.assignee,
        "base": base.cloned().unwrap_or_else(|| json!({})),
    });
    if let Some(status) = &action.to_status {
        set["status"] = json!(status);
    }
    let set = match ctx.kernel.call(ctx.caller, "task.set", set) {
        Ok(v) => v,
        Err(e) => return Some(e.message),
    };
    if set["stale"].as_object().is_some_and(|s| !s.is_empty()) {
        return Some("changed since it was planned; not overwritten".into());
    }
    let plan = &loaded.plan;
    let title = |id: &str| plan.get(id).map_or(id.to_owned(), |i| i.title.clone());
    let due = plan.get(&action.milestone).and_then(|m| m.due.as_deref());
    let text = allocation::comment(&title(&action.project), &title(&action.milestone), due);
    let said = ctx.kernel.call(
        ctx.caller,
        "task.comment",
        json!({ "project": loaded.project.id, "id": action.task, "text": text }),
    );
    said.err()
        .map(|e| format!("assigned, but the comment failed: {}", e.message))
}

/// Plan and apply the allocation now, and log the run.
pub fn apply(
    board: &Board,
    ctx: &Ctx<'_>,
    loaded: &Loaded,
    trigger: &str,
) -> Result<Run, RpcError> {
    let assessments = assess_all(&loaded.plan);
    let plan: Allocation = allocation::allocate(&loaded.plan, &assessments, &Ready(&loaded.ready));
    let revs = revs(board, ctx, &loaded.project)?;
    let mut items = Vec::new();
    for action in plan.projects.iter().flat_map(|p| &p.actions) {
        let failure = assign(ctx, loaded, action, revs.get(&action.task));
        let assigned = failure.as_deref().is_none_or(|f| f.starts_with("assigned"));
        items.push(RunItem {
            task: action.task.clone(),
            title: action.title.clone(),
            project: action.project.clone(),
            milestone: action.milestone.clone(),
            assignee: action.assignee.clone(),
            from_status: action.from_status.clone(),
            to_status: action.to_status.clone(),
            outcome: if assigned { "assigned" } else { "failed" }.into(),
            note: failure,
        });
    }
    let projects = plan
        .projects
        .iter()
        .map(|p| RunProject {
            project: p.project.clone(),
            title: p.title.clone(),
            outcome: word(p.outcome),
            reason: p.block_reason.map(|r| r.words().to_owned()),
            skipped: p.skipped.len(),
        })
        .collect();
    let assigned = items.iter().filter(|i| i.outcome == "assigned").count();
    let mut run = Run {
        id: 0,
        project: loaded.project.id.clone(),
        at_ms: kernel::now_ms(),
        day: loaded.plan.today.clone(),
        trigger: trigger.to_owned(),
        failed: items.len() - assigned,
        assigned,
        items,
        projects,
    };
    run.id = ctx.kernel.write(|w| {
        let text = serde_json::to_string(&run).map_err(|e| RpcError::internal(e.to_string()))?;
        w.conn().execute(
            "INSERT INTO planning_runs (project, at_ms, day, trigger, run) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run.project, run.at_ms, run.day, run.trigger, text],
        )?;
        Ok(w.conn().last_insert_rowid())
    })?;
    Ok(run)
}

/// A project's logged runs, newest first.
pub fn runs(conn: &Connection, project: &str, limit: u32) -> Result<Vec<Run>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, run FROM planning_runs WHERE project = ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![project, limit], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, text) = row?;
        let mut run: Run =
            serde_json::from_str(&text).map_err(|e| RpcError::internal(e.to_string()))?;
        run.id = id;
        out.push(run);
    }
    Ok(out)
}

/// Whether a daily run of `project` was logged on `day`.
fn ran_on(conn: &Connection, project: &str, day: &str) -> Result<bool, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM planning_runs WHERE project = ?1 AND day = ?2 AND trigger = 'daily'",
        params![project, day],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The daily allocation: once a UTC day, for each project whose config asks
/// for it. Called from the core's timer; a failure is logged, never fatal.
pub fn run_daily(kernel: &Kernel, board: &Board) {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    let Ok(projects) = kernel.read(project::all) else {
        return;
    };
    let today = planning::dates::today(kernel::now_ms());
    for project in projects {
        // Cheap checks first: the timer calls this every few seconds.
        let daily = project_config(Path::new(&project.path))
            .ok()
            .and_then(|c| Settings::from_config(&c).ok())
            .is_some_and(|s| s.allocation == AllocationMode::Daily);
        if !daily
            || kernel
                .read(|c| ran_on(c, &project.id, &today))
                .unwrap_or(true)
        {
            continue;
        }
        let id = project.id.clone();
        let outcome = plan_of(board, &ctx, project, Some(&today))
            .and_then(|loaded| apply(board, &ctx, &loaded, "daily"));
        match outcome {
            Ok(run) => crate::server::log(&format!(
                "planning {id}: daily allocation assigned {}, {} failed",
                run.assigned, run.failed
            )),
            Err(e) => crate::server::log(&format!("planning {id}: {}", e.message)),
        }
    }
}
