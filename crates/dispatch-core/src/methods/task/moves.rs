//! `task.move`: a task, with its sub-issues, comments and records, to
//! another project. Each gets a new key there; the old id and key still
//! open it from either project.
//!
//! Which tasks go and how their fields change is decided by `plan`, which
//! takes values; `move_task` reads both boards and sends the commands.

use std::collections::{BTreeMap, VecDeque};

use home::Command;
use home::model::keys::{format_key, number_of};
use home::model::{Fields, StatusModel};
use home::rules::moves::MovedTo;
use home::{Record, Task};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::board::{Board, applied, cid_or_new, random_hex, refused};
use super::keys::project_key;
use super::types::TaskView;
use crate::homes::status_model;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MoveParams {
    pub project: String,
    /// The task's id or key (`DIS-123`).
    pub id: String,
    /// The project it moves to: its id, name or folder.
    pub to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Moved {
    /// The task as it now stands in the other project.
    pub task: TaskView,
    /// Every task that moved (the task and its sub-issues): old id to new.
    pub ids: BTreeMap<String, String>,
}

/// One task to adopt in the other project.
#[derive(Debug, Clone, PartialEq)]
pub struct Adoption {
    pub old: String,
    pub new: String,
    pub fields: Fields,
    pub records: Vec<Record>,
}

/// The task `root` and its sub-issues, parents first.
fn subtree(board: &home::Board, root: &str) -> Vec<String> {
    let mut out = vec![root.to_owned()];
    let mut work = VecDeque::from([root.to_owned()]);
    while let Some(id) = work.pop_front() {
        for (child, _) in home::rules::relations::children(board, &id) {
            if !out.contains(child) {
                out.push(child.clone());
                work.push_back(child.clone());
            }
        }
    }
    out
}

/// What each moving task becomes in the other project: a new id, its old
/// key kept in `movedFrom`, links to tasks that moved mapped to their new
/// ids and links to tasks that stayed dropped, and a status the other
/// project has (its first backlog status when it lacks this one).
pub fn plan(
    board: &home::Board,
    key: &str,
    root: &str,
    target: &StatusModel,
    new_id: &mut impl FnMut(&Task) -> String,
) -> Vec<Adoption> {
    let ids = subtree(board, root);
    let map: BTreeMap<String, String> = ids
        .iter()
        .filter_map(|id| Some((id.clone(), new_id(board.live(id)?))))
        .collect();
    let mapped = |v: &Value| {
        v.as_str()
            .and_then(|id| map.get(id))
            .map(|n| Value::from(n.as_str()))
    };
    ids.iter()
        .filter_map(|old| {
            let task = board.live(old)?;
            let mut fields: Fields = task
                .fields
                .iter()
                .filter(|(k, _)| !home::model::STAMPED.contains(&k.as_str()) || *k == "created")
                .map(|(k, f)| (k.clone(), f.value.clone()))
                .collect();
            fields.remove("number");
            for one in ["parent", "milestone", "duplicateOf"] {
                if let Some(v) = fields.get(one) {
                    let v = mapped(v).unwrap_or(Value::Null);
                    fields.insert(one.into(), v);
                }
            }
            for many in ["blockedBy", "relatedTo"] {
                if let Some(Value::Array(list)) = fields.get(many) {
                    let kept: Vec<Value> = list.iter().filter_map(mapped).collect();
                    fields.insert(many.into(), Value::from(kept));
                }
            }
            let status = fields.get("status").and_then(Value::as_str).unwrap_or("");
            if !target.has(status) {
                fields.insert("status".into(), Value::from(target.initial()));
            }
            let mut from: Vec<Value> = fields
                .get("movedFrom")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(n) = number_of(task) {
                from.push(Value::from(format_key(key, n)));
            }
            fields.insert("movedFrom".into(), Value::from(from));
            Some(Adoption {
                old: old.clone(),
                new: map.get(old)?.clone(),
                fields,
                records: task.records.clone(),
            })
        })
        .collect()
}

fn move_task(board: &Board, ctx: &Ctx<'_>, p: &MoveParams) -> Result<Moved, RpcError> {
    let from = Board::project(ctx, &p.project)?;
    let to = Board::project(ctx, &p.to)?;
    if from.id == to.id {
        return Err(RpcError::invalid_params(
            "the task is already in that project",
        ));
    }
    let root = board.resolve(ctx, &from, &p.id)?;
    board.check_holds(ctx, &from, &root)?;
    let key = project_key(&from)?;
    let target = status_model(std::path::Path::new(&to.path))?;
    let adoptions = ctx.kernel.read(|conn| {
        board.read(conn, &from, |state, _| {
            if state.live(&root).is_none() {
                return Err(refused(home::Refusal::UnknownTask { id: root.clone() }));
            }
            let mut new_id = |t: &Task| {
                let container = t.value("kind").is_some_and(|k| k != "task");
                format!("{}-{}", if container { "e" } else { "t" }, random_hex())
            };
            Ok(plan(state, &key, &root, &target, &mut new_id))
        })
    })?;
    // Every task that moves must be one the caller may change.
    for a in &adoptions {
        board.check_holds(ctx, &from, &a.old)?;
    }
    let mut ids = BTreeMap::new();
    for a in &adoptions {
        let command = Command::Adopt {
            id: a.new.clone(),
            fields: a.fields.clone(),
            records: a.records.clone(),
        };
        let (renamed, _) = applied(board.submit(ctx, &to, &cid_or_new(None), &command)?)?;
        ids.insert(a.old.clone(), renamed.unwrap_or_else(|| a.new.clone()));
    }
    for a in adoptions.iter().rev() {
        let dest = MovedTo {
            project: to.id.clone(),
            id: ids[&a.old].clone(),
            number: None,
        };
        let command = Command::MovedOut {
            id: a.old.clone(),
            to: dest,
        };
        applied(board.submit(ctx, &from, &cid_or_new(None), &command)?)?;
    }
    let task = board.task(ctx, &to, &ids[&root])?;
    Ok(Moved { task, ids })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add(
        table,
        method(
            "task.move",
            "Move a task, with its sub-issues, comments and records, to another project.\n\nEach \
             gets a new key there; the old id and key still open it. Links to tasks that stay \
             behind are dropped.",
            move |ctx, p: MoveParams| move_task(&b, ctx, &p),
        )
        .positional(&["id", "to"])
        .render(|v| {
            format!(
                "Moved to {} as {}.",
                v["task"]["project"].as_str().unwrap_or(""),
                v["task"]["key"]
                    .as_str()
                    .or(v["task"]["id"].as_str())
                    .unwrap_or("")
            )
        }),
    );
}
