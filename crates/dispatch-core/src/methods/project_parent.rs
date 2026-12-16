//! Nested workspace projects: a project may sit under another (a repo under
//! the product it belongs to). The nesting is a tree; nothing may be its own
//! ancestor, and removing a project lifts its children to the top.

use std::collections::HashMap;

use kernel::Write;
use kernel::methods::{MethodTable, event, method};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::project::{self, Project};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetParams {
    /// The project's id, name or path.
    project: String,
    /// The project to nest it under, by id, name or path. `null` or absent
    /// puts it at the top.
    parent: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectChanged {
    project: Project,
}

pub(super) fn register(table: &mut MethodTable) {
    table.add_event(event::<ProjectChanged>(
        "project.changed",
        "A project's fields changed, such as the project it is nested under.",
        "Replace the project whose `id` matches in `projects`.",
    ));
    table.add(
        method(
            "project.set",
            "Nest a project under another, or put it back at the top.\n\n\
             A project cannot be nested under itself or under one of its own \
             children.",
            |ctx, p: SetParams| {
                ctx.kernel
                    .write(|w| set(w, &p.project, p.parent.as_deref()))
            },
        )
        .positional(&["project", "parent"]),
    );
}

fn set(w: &mut Write<'_>, key: &str, parent: Option<&str>) -> Result<Project, RpcError> {
    let mut project = named(w.conn(), key)?;
    let parent = match parent {
        Some(key) => {
            let parent = named(w.conn(), key)?;
            let above = ancestors(w.conn(), &parent.id)?;
            let above: Vec<&str> = above.iter().map(|p| p.id.as_str()).collect();
            check_no_loop(&project.id, &parent.id, &above)?;
            Some(parent.id)
        }
        None => None,
    };
    w.conn().execute(
        "UPDATE projects SET parent = ?2 WHERE id = ?1",
        (&project.id, &parent),
    )?;
    project.parent = parent;
    w.emit(
        "project.changed",
        &ProjectChanged {
            project: project.clone(),
        },
    )?;
    Ok(project)
}

fn named(conn: &Connection, key: &str) -> Result<Project, RpcError> {
    project::find(conn, key)?.ok_or_else(|| {
        RpcError::not_found(format!("no project `{key}`")).hint("Run `dispatch-core project list`.")
    })
}

/// Refuse nesting `child` under `parent` when `parent` is `child` or sits
/// below it. `above_parent` is `parent`'s ancestors, nearest first.
fn check_no_loop(child: &str, parent: &str, above_parent: &[&str]) -> Result<(), RpcError> {
    if parent == child || above_parent.contains(&child) {
        return Err(RpcError::invalid_params(format!(
            "nesting `{child}` under `{parent}` would make a loop"
        ))
        .hint("Move the parent out from under this project first."));
    }
    Ok(())
}

/// The projects `id` is nested under, nearest first. A missing project, or
/// one at the top, has none.
pub fn ancestors(conn: &Connection, id: &str) -> Result<Vec<Project>, RpcError> {
    let mut by_id: HashMap<String, Project> = project::list(conn)?
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let mut next = by_id.get(id).and_then(|p| p.parent.clone());
    let mut found = Vec::new();
    // Each project leaves the map as it is visited, so a loop already in
    // the store ends the walk instead of spinning.
    while let Some(parent) = next.take().and_then(|key| by_id.remove(&key)) {
        next.clone_from(&parent.parent);
        found.push(parent);
    }
    Ok(found)
}

/// Put every project nested under `id` back at the top, announcing each.
pub(super) fn lift_children(w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
    let children: Vec<Project> = project::list(w.conn())?
        .into_iter()
        .filter(|p| p.parent.as_deref() == Some(id))
        .collect();
    w.conn()
        .execute("UPDATE projects SET parent = NULL WHERE parent = ?1", [id])?;
    for mut child in children {
        child.parent = None;
        w.emit("project.changed", &ProjectChanged { project: child })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_no_loop;

    #[test]
    fn a_project_under_itself_or_its_descendant_is_a_loop() {
        assert!(check_no_loop("a", "a", &[]).is_err());
        let err = check_no_loop("a", "c", &["b", "a"]).unwrap_err();
        assert!(err.message.contains("would make a loop"), "{}", err.message);
        assert!(check_no_loop("a", "b", &["c"]).is_ok());
        assert!(check_no_loop("a", "b", &[]).is_ok());
    }
}
