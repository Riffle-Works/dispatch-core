//! Relations at admission: a duplicate closes itself, and a project may
//! close a parent when its last sub-issue is done (`autoCloseParent`) and
//! the open sub-issues of a parent that closes (`autoCloseChildren`).

use home::Command;
use home::model::{Fields, StatusModel};
use home::rules::relations::{children_to_close, parent_to_close};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::board::{Board, applied, cid_or_new};
use crate::homes::project_config;
use crate::methods::project::Project;

/// A task marked a duplicate, with no status asked for, moves to the
/// project's canceled status.
pub fn close_duplicate(fields: &mut Fields, model: &StatusModel) {
    if matches!(fields.get("duplicateOf"), Some(Value::String(_))) && !fields.contains_key("status")
    {
        fields.insert("status".into(), Value::from(model.canceled()));
    }
}

/// The closes the project's config asks for now that `id` was set.
pub fn after_set(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    model: &StatusModel,
    id: &str,
) -> Result<(), RpcError> {
    let config = project_config(std::path::Path::new(&project.path))?;
    let on = |k: &str| config.get(k).and_then(Value::as_bool).unwrap_or(false);
    let (up, down) = (on("autoCloseParent"), on("autoCloseChildren"));
    if !up && !down {
        return Ok(());
    }
    let closes = ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            let status = state
                .live(id)
                .and_then(|t| t.value("status"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !model.is_done(&status) {
                return Ok(Vec::new());
            }
            let mut closes: Vec<(String, String)> = Vec::new();
            if down {
                closes.extend(
                    children_to_close(state, model, id)
                        .into_iter()
                        .map(|c| (c, status.clone())),
                );
            }
            if up && let Some(parent) = parent_to_close(state, model, id) {
                closes.push((parent, model.completed().to_owned()));
            }
            Ok(closes)
        })
    })?;
    for (task, status) in closes {
        let command = Command::Set {
            id: task.clone(),
            fields: Fields::from([("status".to_owned(), Value::from(status))]),
            base: Default::default(),
        };
        applied(board.submit(ctx, project, &cid_or_new(None), &command)?)?;
        // A closed parent may in turn close its own parent or children.
        after_set(board, ctx, project, model, &task)?;
    }
    Ok(())
}
