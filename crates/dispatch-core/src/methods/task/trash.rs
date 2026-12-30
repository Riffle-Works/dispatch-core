//! The trash and housekeeping through the API: `task.remove` trashes,
//! `task.restore` brings back, `task.trash` lists, and `task.tidy` (also run
//! once a day by the core's timer) purges the trash after thirty days,
//! archives closed tasks after `autoArchiveDays` and closes work not started
//! after `autoCloseStaleDays`.

use std::collections::HashMap;
use std::sync::Mutex;

use home::Command;
use home::model::Fields;
use home::rules::trash::{self, TrashedTask};
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::board::{Board, applied, cid_or_new};
use super::keys::project_key;
use super::types::TaskView;
use crate::homes::{project_config, status_model};
use crate::methods::project::{self, Project};
use crate::methods::timed;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RestoreParams {
    pub project: String,
    /// The trashed task's id or key (`DIS-123`).
    pub id: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProjectParams {
    pub project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrashList {
    /// Trashed tasks, newest first.
    pub tasks: Vec<TrashedTask>,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tidied {
    /// Trashed tasks purged (trashed more than thirty days ago).
    pub purged: usize,
    /// Closed tasks archived (`autoArchiveDays`).
    pub archived: usize,
    /// Tasks not started closed as stale (`autoCloseStaleDays`).
    pub closed: usize,
}

fn restore(board: &Board, ctx: &Ctx<'_>, p: &RestoreParams) -> Result<TaskView, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let key = project_key(&project)?;
    let id = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            trash::find(state, &key, &p.id)
                .ok_or_else(|| RpcError::not_found(format!("no task `{}` in the trash", p.id)))
        })
    })?;
    let command = Command::Restore { id: id.clone() };
    applied(board.submit(ctx, &project, &cid_or_new(p.cid.clone()), &command)?)?;
    board.task(ctx, &project, &id)
}

fn list(board: &Board, ctx: &Ctx<'_>, p: &ProjectParams) -> Result<TrashList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let tasks = ctx
        .kernel
        .read(|conn| board.read(conn, &project, |state, _| Ok(trash::list(state))))?;
    Ok(TrashList { tasks })
}

/// A whole number of days from config, when set and positive.
fn days(config: &Value, key: &str) -> Option<i64> {
    config.get(key).and_then(Value::as_i64).filter(|d| *d > 0)
}

/// Purge, archive and close what is due on `now_ms`.
pub fn tidy(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    now_ms: i64,
) -> Result<Tidied, RpcError> {
    let config = project_config(std::path::Path::new(&project.path))?;
    let model = status_model(std::path::Path::new(&project.path))?;
    let (archive_days, stale_days) = (
        days(&config, "autoArchiveDays"),
        days(&config, "autoCloseStaleDays"),
    );
    let before = trash::purge_before(now_ms);
    let (purged, archive, stale) = ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            let purged = state.trash.values().filter(|t| t.at_ms < before).count();
            let archive = archive_days
                .map(|d| trash::to_archive(state, &model, now_ms, d))
                .unwrap_or_default();
            let stale = stale_days
                .map(|d| trash::to_close_stale(state, &model, now_ms, d))
                .unwrap_or_default();
            Ok((purged, archive, stale))
        })
    })?;
    let send = |command: Command| -> Result<(), RpcError> {
        applied(board.submit(ctx, project, &cid_or_new(None), &command)?).map(|_| ())
    };
    if purged > 0 {
        send(Command::Purge { before_ms: before })?;
    }
    if !archive.is_empty() {
        send(Command::SetMany {
            ids: archive.clone(),
            fields: Fields::from([(
                "archivedAt".to_owned(),
                Value::from(home::rules::iso(now_ms)),
            )]),
        })?;
    }
    if !stale.is_empty() {
        send(Command::SetMany {
            ids: stale.clone(),
            fields: Fields::from([("status".to_owned(), Value::from(model.canceled()))]),
        })?;
    }
    Ok(Tidied {
        purged,
        archived: archive.len(),
        closed: stale.len(),
    })
}

/// Tidy every project this core keeps (`timed`), once a day each. Called from
/// the core's timer.
pub fn run_daily(kernel: &Kernel, board: &Board) {
    static DONE: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
    let now = kernel::now_ms();
    let today = now / (24 * 60 * 60 * 1000);
    let Ok(projects) = kernel.read(project::all) else {
        return;
    };
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    for project in projects.into_iter().filter(|p| timed::here(&ctx, board, p)) {
        {
            let mut done = DONE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let done = done.get_or_insert_with(HashMap::new);
            if done.get(&project.id) == Some(&today) {
                continue;
            }
            done.insert(project.id.clone(), today);
        }
        match tidy(board, &ctx, &project, now) {
            Ok(t) if t.purged + t.archived + t.closed > 0 => crate::server::log(&format!(
                "tasks {}: purged {}, archived {}, closed {} stale",
                project.id, t.purged, t.archived, t.closed
            )),
            Ok(_) => {}
            Err(e) => {
                crate::server::log(&format!("tasks {}: tidy failed: {}", project.id, e.message));
            }
        }
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add(
        table,
        method(
            "task.restore",
            "Bring a task back from the trash, as it was.\n\nThe trash keeps a removed task for \
             thirty days.",
            move |ctx, p: RestoreParams| restore(&b, ctx, &p),
        )
        .positional(&["id"])
        .render(super::render::render_one),
    );
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.trash",
            "List the trash: removed tasks that can still be restored, newest first.",
            move |ctx, p: ProjectParams| list(&b, ctx, &p),
        )
        .render(|v| {
            let tasks = v["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
            if tasks.is_empty() {
                return "The trash is empty.".into();
            }
            tasks
                .iter()
                .map(|t| {
                    format!(
                        "{}  {}",
                        t["id"].as_str().unwrap_or(""),
                        t["title"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }),
    );
    let b = board.clone();
    super::add(
        table,
        method(
            "task.tidy",
            "Purge the trash after thirty days, archive closed tasks after `autoArchiveDays` and \
             close work not started after `autoCloseStaleDays` (both in \
             `.dispatch/config.yml`).\n\nThe core does this once a day by itself.",
            move |ctx, p: ProjectParams| {
                let project = Board::project(ctx, &p.project)?;
                tidy(&b, ctx, &project, kernel::now_ms())
            },
        )
        .render(|v| {
            format!(
                "Purged {}, archived {}, closed {} stale.",
                v["purged"], v["archived"], v["closed"]
            )
        }),
    );
}
