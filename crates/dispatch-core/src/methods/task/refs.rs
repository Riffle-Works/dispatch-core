//! References that cross boards: a milestone, board project or initiative
//! on one project's board holding tasks from another's.
//!
//! `parent`, `milestone` and `initiatives` may name a task on any board the
//! caller can read. A key (`DIS-12`) resolves on the board whose prefix it
//! carries; a bare id on the task's own board first, then on the one other
//! board that has it. What is stored is the bare id, so a task that moves
//! (and so gets a new id) reads as missing; it is never rebound.

use home::model::keys;
use home::rules::relations::Related;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::board::Board;
use super::keys::project_key;
use super::types::{TaskList, TaskView, view};
use crate::homes::status_model;
use crate::methods::caller::{Reach, check_project};
use crate::methods::project::{self, Project};

/// The fields that may name a task on another board.
pub const ACROSS: &[&str] = &["parent", "milestone", "initiatives"];

/// A task on some project's board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskRef {
    pub project: String,
    pub id: String,
}

/// Every board the caller may read, `from` first.
pub(crate) fn boards(ctx: &Ctx<'_>, from: &Project) -> Result<Vec<Project>, RpcError> {
    ctx.kernel.read(|conn| {
        let mut all: Vec<Project> = project::all(conn)?
            .into_iter()
            .filter(|p| p.id != from.id && check_project(ctx, conn, p, Reach::Read).is_ok())
            .collect();
        all.insert(0, from.clone());
        Ok(all)
    })
}

fn live(board: &Board, ctx: &Ctx<'_>, project: &Project, id: &str) -> Result<bool, RpcError> {
    ctx.kernel
        .read(|conn| board.read(conn, project, |state, _| Ok(state.live(id).is_some())))
}

/// One answer, or none; two are refused, never guessed between.
fn one(text: &str, mut hits: Vec<TaskRef>) -> Result<Option<TaskRef>, RpcError> {
    if hits.len() > 1 {
        let on: Vec<String> = hits.iter().map(|h| h.project.clone()).collect();
        return Err(RpcError::invalid_params(format!(
            "`{text}` names a task on more than one board: {}",
            on.join(", ")
        ))
        .hint("Name it by its key, or give the tasks different ids."));
    }
    Ok(hits.pop())
}

/// The task `text` names from `from`'s board, on any board the caller may
/// read: `None` when it names no live task.
pub fn resolve(
    board: &Board,
    ctx: &Ctx<'_>,
    from: &Project,
    text: &str,
) -> Result<Option<TaskRef>, RpcError> {
    let at = |p: &Project, id: String| TaskRef {
        project: p.id.clone(),
        id,
    };
    // Its own board first: an id, its own key, or the old key of a task
    // that moved here.
    let own = board.resolve(ctx, from, text)?;
    if live(board, ctx, from, &own)? {
        return Ok(Some(at(from, own)));
    }
    let others = boards(ctx, from)?.split_off(1);
    // An id, on whichever other board has it.
    let mut hits = Vec::new();
    for p in &others {
        if live(board, ctx, p, text)? {
            hits.push(at(p, text.to_owned()));
        }
    }
    // A key, on the board whose prefix it carries. An id can read as a key
    // too (`e-12345678` as `E-12345678`), so both are tried.
    if let Some((prefix, _)) = keys::parse_key(text) {
        for p in &others {
            let key = project_key(p)?;
            if !key.eq_ignore_ascii_case(&prefix) {
                continue;
            }
            let found = ctx.kernel.read(|conn| {
                board.read(conn, p, |state, _| Ok(keys::resolve(state, &key, text)))
            })?;
            if let Some(hit) = found.map(|id| at(p, id))
                && !hits.contains(&hit)
            {
                hits.push(hit);
            }
        }
    }
    one(text, hits)
}

/// Whether `task` names `id` in one of [`ACROSS`].
fn names(task: &home::Task, id: &str) -> bool {
    ACROSS.iter().any(|f| match task.value(f) {
        Some(Value::String(s)) => s == id,
        Some(Value::Array(list)) => list.iter().any(|v| v == id),
        _ => false,
    })
}

/// Every task, on any board the caller may read, whose `parent`,
/// `milestone` or `initiatives` names `container`, every status included.
/// The container must be live on its board. Each view carries its
/// `project` and `id`: the child's [`TaskRef`].
pub fn children(
    board: &Board,
    ctx: &Ctx<'_>,
    container: &TaskRef,
) -> Result<Vec<TaskView>, RpcError> {
    let home = Board::project_to_read(ctx, &container.project)?;
    if !live(board, ctx, &home, &container.id)? {
        return Err(
            RpcError::not_found(format!("no task `{}` in `{}`", container.id, home.name))
                .hint("A task that moved has a new id on its new board."),
        );
    }
    let all = boards(ctx, &home)?;
    // A bare id reaches across only when no other board has it too.
    let mut holders = 0;
    for p in &all {
        holders += usize::from(live(board, ctx, p, &container.id)?);
    }
    let mut out = Vec::new();
    for p in &all {
        if p.id != home.id && holders > 1 {
            continue;
        }
        let model = status_model(std::path::Path::new(&p.path))?;
        let key = project_key(p)?;
        let shown = ctx.kernel.read(|conn| {
            board.read(conn, p, |state, pending| {
                let index = Related::of(state, &model);
                Ok(state
                    .tasks
                    .iter()
                    .filter(|(id, t)| !t.removed && *id != &container.id)
                    .filter(|(_, t)| names(t, &container.id))
                    .map(|(id, t)| {
                        view(&p.id, &key, id, t, false, pending.contains(id)).related_in(&index)
                    })
                    .collect::<Vec<_>>())
            })
        })?;
        out.extend(shown);
    }
    Ok(out)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RefParams {
    project: String,
    /// A task's id or key (`DIS-12`), as `parent` would take it.
    text: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Found {
    /// The board and id it names; absent when it names no live task.
    found: Option<TaskRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChildrenParams {
    project: String,
    /// The container's id or key.
    id: String,
}

fn find(board: &Board, ctx: &Ctx<'_>, p: &RefParams) -> Result<Found, RpcError> {
    let from = Board::project_to_read(ctx, &p.project)?;
    Ok(Found {
        found: resolve(board, ctx, &from, &p.text)?,
    })
}

fn list(board: &Board, ctx: &Ctx<'_>, p: &ChildrenParams) -> Result<TaskList, RpcError> {
    let from = Board::project_to_read(ctx, &p.project)?;
    let container = resolve(board, ctx, &from, &p.id)?.ok_or_else(|| {
        RpcError::not_found(format!("no task `{}` in `{}`", p.id, from.name))
            .hint("A task that moved has a new id on its new board.")
    })?;
    Ok(TaskList {
        tasks: children(board, ctx, &container)?,
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.ref",
            "Which task an id or key names from a project's board, on any board.\n\nA key \
             resolves on the board whose prefix it carries; an id on this board first, then \
             on the one other board that has it.",
            move |ctx, p: RefParams| find(&b, ctx, &p),
        )
        .positional(&["text"]),
    );
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.children",
            "The tasks under a container, from every board: those whose `parent`, \
             `milestone` or `initiatives` names it, every status included.",
            move |ctx, p: ChildrenParams| list(&b, ctx, &p),
        )
        .positional(&["id"])
        .render(super::render::render_list),
    );
}
