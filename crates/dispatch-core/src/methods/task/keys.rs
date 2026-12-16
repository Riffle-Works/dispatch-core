//! Issue keys through the API: a project's key from its config, `DIS-123`
//! taken wherever a task id is, `task.branch` and `task.number`.

use home::Command;
use home::model::Fields;
use home::model::keys::{self, branch_format, branch_name, branch_person, number_of};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::board::{Board, applied, cid_or_new, refused};
use crate::homes::project_config;
use crate::methods::project::Project;

/// A project's key: `key:` in `.dispatch/config.yml`, else from its name.
pub fn project_key(project: &Project) -> Result<String, RpcError> {
    let config = project_config(std::path::Path::new(&project.path))?;
    keys::project_key(&config, &project.name).map_err(|e| {
        RpcError::invalid_params(format!("{}/.dispatch/config.yml: {e}", project.path))
    })
}

impl Board {
    /// The task id `text` names in `project`: an id as is, or a key such as
    /// `DIS-123`. Text that names neither is returned unchanged, so the
    /// caller's usual "no task" answer follows.
    pub fn resolve(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        text: &str,
    ) -> Result<String, RpcError> {
        if keys::parse_key(text).is_none() {
            return Ok(text.to_owned());
        }
        let key = project_key(project)?;
        ctx.kernel.read(|conn| {
            self.read(conn, project, |state, _| {
                Ok(keys::resolve(state, &key, text).unwrap_or_else(|| text.to_owned()))
            })
        })
    }

    /// The same for every task a link names. `parent`, `milestone` and
    /// `initiatives` may name a task on another board (`refs`); the rest
    /// name tasks of this project. Text that names nothing is kept, for
    /// the links check to refuse.
    pub fn resolve_links(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        fields: &mut Fields,
    ) -> Result<(), RpcError> {
        for name in super::links::LINKS {
            let across = super::refs::ACROSS.contains(name);
            let one = |text: &str| -> Result<String, RpcError> {
                if across {
                    let found = super::refs::resolve(self, ctx, project, text)?;
                    return Ok(found.map_or_else(|| text.to_owned(), |r| r.id));
                }
                self.resolve(ctx, project, text)
            };
            match fields.get_mut(*name) {
                Some(Value::String(id)) => *id = one(id)?,
                Some(Value::Array(ids)) => {
                    for id in ids.iter_mut() {
                        if let Value::String(text) = id {
                            *text = one(text)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BranchParams {
    pub project: String,
    /// The task's id or key (`DIS-123`).
    pub id: String,
    /// Whose branch: a handle such as `wyat` or `human:wyat`. Defaults to
    /// the task's assignee; with neither, the branch has no person part.
    pub person: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskBranch {
    pub id: String,
    pub key: String,
    /// The git branch name, from `branchFormat` in the project's config
    /// (default `{person}/{key}-{title}`).
    pub branch: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NumberParams {
    pub project: String,
    pub cid: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Numbered {
    /// How many tasks were given a number.
    pub numbered: usize,
}

fn branch(board: &Board, ctx: &Ctx<'_>, p: &BranchParams) -> Result<TaskBranch, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let id = board.resolve(ctx, &project, &p.id)?;
    let config = project_config(std::path::Path::new(&project.path))?;
    let key = project_key(&project)?;
    let (number, title, assignee) = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let task = state
                .live(&id)
                .ok_or_else(|| refused(home::Refusal::UnknownTask { id: id.clone() }))?;
            let text = |f: &str| {
                task.value(f)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            Ok((number_of(task), text("title"), text("assignee")))
        })
    })?;
    let number = number.ok_or_else(|| {
        RpcError::invalid_params(format!("task {id} has no number, so no key"))
            .hint("Containers have no key. For an older task, run `task number` first.")
    })?;
    let person = branch_person(p.person.as_deref().unwrap_or(&assignee));
    Ok(TaskBranch {
        key: keys::format_key(&key, number),
        branch: branch_name(
            branch_format(&config),
            &key,
            number,
            &title,
            person.as_deref(),
        ),
        id,
    })
}

fn number(board: &Board, ctx: &Ctx<'_>, p: NumberParams) -> Result<Numbered, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let numbered = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(home::rules::numbers::unnumbered(state).len())
        })
    })?;
    if numbered > 0 {
        applied(board.submit(ctx, &project, &cid_or_new(p.cid), &Command::Number {})?)?;
    }
    Ok(Numbered { numbered })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add_open(
        table,
        method(
            "task.branch",
            "The git branch name for a task: `<person>/dis-123-short-title`.\n\nThe format is \
             `branchFormat` in `.dispatch/config.yml`, with `{person}`, `{key}`, `{number}` and \
             `{title}`.",
            move |ctx, p: BranchParams| branch(&b, ctx, &p),
        )
        .positional(&["id"])
        .render(|v| v["branch"].as_str().unwrap_or("").to_owned()),
    );
    let b = board.clone();
    super::add(
        table,
        method(
            "task.number",
            "Give every task without a number one, oldest first, so each has a key.\n\nNew \
             tasks are numbered as they are created; this is for tasks made before keys.",
            move |ctx, p: NumberParams| number(&b, ctx, p),
        )
        .render(|v| format!("Numbered {} tasks.", v["numbered"])),
    );
}
