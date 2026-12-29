//! `task.history` and `audit.list`: what the log says happened, read by a
//! pure fold over the project's commands (`home::rules::history`).

use std::fmt::Write as _;

use home::rules::history::{self, Change, InStatus, Logged};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::board::Board;
use crate::methods::project::Project;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryParams {
    pub project: String,
    /// The task's id or key (`DIS-123`).
    pub id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub id: String,
    /// Every change to the task, oldest first.
    pub changes: Vec<Change>,
    /// How long it spent in each status, up to now.
    pub time_in_status: Vec<InStatus>,
    /// True when the log no longer holds the project's first commands (it
    /// was restored from a snapshot), so older changes are missing.
    pub partial: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuditParams {
    pub project: String,
    /// Only changes by this actor (`human:wyat`, `session:…`).
    pub actor: Option<String>,
    /// Only changes at or after this time, in ms since the epoch.
    pub since_ms: Option<i64>,
    /// Only changes before this time, in ms since the epoch.
    pub until_ms: Option<i64>,
    /// At most this many, newest first (default 200).
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Audit {
    /// Changes across the project, newest first.
    pub changes: Vec<Change>,
    pub partial: bool,
}

/// Every task change in a project's log, and whether the log is partial.
fn changes(board: &Board, project: &Project) -> Result<(Vec<Change>, bool), RpcError> {
    let (entries, oldest) = board.read_replica(project, |log| {
        Ok((log.entries_after(0, u32::MAX)?, log.oldest()?))
    })?;
    let logged = entries.into_iter().filter_map(|e| {
        Some(Logged {
            at_ms: e.at_ms,
            actor: e.actor,
            cid: e.cid,
            command: serde_json::from_value(e.command).ok()?,
        })
    });
    Ok((history::fold(logged), oldest > 1))
}

fn task_history(board: &Board, ctx: &Ctx<'_>, p: &HistoryParams) -> Result<History, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let id = board.resolve(ctx, &project, &p.id)?;
    let (all, partial) = changes(board, &project)?;
    let changes: Vec<Change> = all.into_iter().filter(|c| c.task == id).collect();
    // A partial log may lack a task that is older than what it holds.
    if changes.is_empty() && !partial {
        return Err(RpcError::not_found(format!("no history for task `{id}`")));
    }
    let time_in_status = history::time_in_status(&changes, kernel::now_ms());
    Ok(History {
        id,
        changes,
        time_in_status,
        partial,
    })
}

fn audit(board: &Board, ctx: &Ctx<'_>, p: &AuditParams) -> Result<Audit, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let (all, partial) = changes(board, &project)?;
    let mut changes: Vec<Change> = all
        .into_iter()
        .filter(|c| p.actor.as_deref().is_none_or(|a| c.actor == a))
        .filter(|c| p.since_ms.is_none_or(|t| c.at_ms >= t))
        .filter(|c| p.until_ms.is_none_or(|t| c.at_ms < t))
        .collect();
    changes.reverse();
    changes.truncate(p.limit.unwrap_or(200) as usize);
    Ok(Audit { changes, partial })
}

fn render_change(c: &serde_json::Value) -> String {
    let s = |k: &str| c[k].as_str().unwrap_or("").to_owned();
    let what = match s("what").as_str() {
        "set" => format!("set {} to {}", s("field"), c["new"]),
        "record" => format!(
            "added a {}",
            c["record"]["kind"].as_str().unwrap_or("record")
        ),
        other => other.to_owned(),
    };
    format!(
        "{}  {}  {}  {what}",
        home::rules::iso(c["atMs"].as_i64().unwrap_or(0)),
        s("task"),
        s("actor")
    )
}

fn render_list(v: &serde_json::Value) -> String {
    v["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(render_change)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.history",
            "A task's history from the log: who changed which field when, from what to what, \
             with comments and records, and the time it spent in each status.",
            move |ctx, p: HistoryParams| task_history(&b, ctx, &p),
        )
        .positional(&["id"])
        .render(|v| {
            let mut out = render_list(v);
            for s in v["timeInStatus"].as_array().into_iter().flatten() {
                let hours = s["ms"].as_f64().unwrap_or(0.0) / 3_600_000.0;
                let _ = write!(
                    out,
                    "\n  {}: {hours:.1}h",
                    s["status"].as_str().unwrap_or("")
                );
            }
            out
        }),
    );
    let b = board.clone();
    super::add_open(
        table,
        method(
            "audit.list",
            "Every change in a project, newest first, filtered by actor and time.",
            move |ctx, p: AuditParams| audit(&b, ctx, &p),
        )
        .render(render_list),
    );
}
