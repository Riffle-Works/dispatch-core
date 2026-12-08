//! Private projects (C3): the `access` collection's one item, `project`,
//! holds `{ "private": bool }`. A private project is shut to anyone who is
//! not one of its people, so only one of them may make it private, and its
//! last person stays.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Role, people};
use crate::collection::{At, Change, Item, Op, Refuse};
use crate::rules::Board;

/// The kind holding who may see the project.
pub const ACCESS: &str = "access";
/// Its one item.
pub const PROJECT: &str = "project";

/// Whether the project is private.
pub fn is_private(board: &Board) -> bool {
    board
        .collections
        .get(ACCESS)
        .and_then(|items| items.get(PROJECT))
        .is_some_and(|item| !item.removed && item.value["private"] == Value::Bool(true))
}

/// Refuse removing a private project's last person.
pub(super) fn keeps_someone(board: &Board) -> Result<(), Refuse> {
    if is_private(board) && people(board).len() == 1 {
        return Err(Refuse::conflict(
            "a private project keeps at least one of its people",
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    private: bool,
}

pub(super) fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    if at.id != PROJECT {
        return Err(Refuse::invalid(format!(
            "`{ACCESS}` holds one item, `{PROJECT}`"
        )));
    }
    let value = match serde_json::from_value::<Op>(op.clone()) {
        Ok(Op::Put { value }) => value,
        Ok(Op::Patch { fields }) => Value::Object(fields),
        _ => {
            return Err(Refuse::invalid(
                "access takes `put` or `patch` with `private`",
            ));
        }
    };
    let access: Access = serde_json::from_value(value)
        .map_err(|e| Refuse::invalid(format!("access is `{{\"private\": bool}}`: {e}")))?;
    let actor = at.stamp.actor.as_str();
    let all = people(at.board);
    let mine = all.iter().find(|(_, p)| p.is(actor)).map(|(_, p)| p.role);
    if access.private && mine.is_none() {
        return Err(Refuse::conflict(
            "only one of a project's people may make it private, so someone still sees it",
        ));
    }
    if all.iter().any(|(_, p)| p.role.manages()) && !mine.is_some_and(Role::manages) {
        return Err(Refuse::conflict(
            "only an owner or admin changes who may see this project",
        ));
    }
    let value = json!({ "private": access.private });
    if current.is_some_and(|item| item.value == value) {
        return Ok(Change::Unchanged);
    }
    Ok(Change::Put(value))
}
