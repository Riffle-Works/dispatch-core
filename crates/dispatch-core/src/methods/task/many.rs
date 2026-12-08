//! `task.setMany`: the same fields on many tasks in one command, applied
//! all or none, for multi-select in the app and for agents.

use home::Command;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::board::{Board, applied, cid_or_new, put};
use super::handlers::admit_set;
use super::relations;
use super::types::TaskView;
use crate::homes::status_model;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetManyParams {
    pub project: String,
    /// The tasks, by id or key (`DIS-123`).
    pub ids: Vec<String>,
    pub status: Option<String>,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    /// Any task fields, by name.
    pub fields: Option<home::model::Fields>,
    pub cid: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetMany {
    /// Each task as it now stands, in the order asked.
    pub tasks: Vec<TaskView>,
}

fn set_many(board: &Board, ctx: &Ctx<'_>, p: SetManyParams) -> Result<SetMany, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    if p.ids.is_empty() {
        return Err(RpcError::invalid_params("`ids` names no task"));
    }
    let mut ids = Vec::with_capacity(p.ids.len());
    for id in &p.ids {
        let id = board.resolve(ctx, &project, id)?;
        board.check_holds(ctx, &project, &id)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut fields = p.fields.unwrap_or_default();
    put(&mut fields, "status", p.status.map(|s| model.resolve(&s)));
    put(&mut fields, "title", p.title);
    put(&mut fields, "priority", p.priority);
    put(&mut fields, "assignee", p.assignee);
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    admit_set(board, ctx, &project, &model, &mut fields, &refs)?;
    let command = Command::SetMany {
        ids: ids.clone(),
        fields,
    };
    applied(board.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
    if let Command::SetMany { fields, .. } = &command
        && fields.contains_key("status")
    {
        for id in &ids {
            relations::after_set(board, ctx, &project, &model, id)?;
        }
    }
    let tasks = ids
        .iter()
        .map(|id| board.task(ctx, &project, id))
        .collect::<Result<_, _>>()?;
    Ok(SetMany { tasks })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.setMany",
            "Set the same fields on many tasks, all or none.\n\nOne task that does not exist \
             (or that a session does not hold) refuses the whole batch and changes nothing.",
            move |ctx, p: SetManyParams| set_many(&b, ctx, p),
        )
        .render(|v| {
            let n = v["tasks"].as_array().map_or(0, Vec::len);
            format!("Set {n} tasks.")
        }),
    );
}
