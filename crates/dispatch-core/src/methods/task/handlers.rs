//! What each task method does once its params are read.

use home::model;
use home::{Ack, Command, Record, Refusal};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::board::{Board, applied, cid_or_new, put, random_hex, refused};
use super::estimate;
use super::links;
use super::refs;
use super::relations;
use super::types::{CreateParams, Created, ListParams, SetParams, SetResult, TaskView};
use crate::homes::{project_config, status_model};
use crate::methods::import::{ImportParams, Imported};
use crate::methods::project::Project;

pub fn create(board: &Board, ctx: &Ctx<'_>, p: CreateParams) -> Result<Created, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut fields = p.fields.unwrap_or_default();
    fields.insert("title".into(), p.title.into());
    put(&mut fields, "body", p.body);
    put(&mut fields, "status", p.status.map(|s| model.resolve(&s)));
    put(&mut fields, "kind", p.kind);
    put(&mut fields, "priority", p.priority);
    put(&mut fields, "parent", p.parent);
    put(&mut fields, "labels", p.labels);
    put(&mut fields, "blockedBy", p.blocked_by);
    put(&mut fields, "writes", p.writes);
    put(&mut fields, "assignee", p.assignee);
    resolve_status(&mut fields, &model);
    relations::close_duplicate(&mut fields, &model);
    estimate::admit(
        &mut fields,
        &project_config(std::path::Path::new(&project.path))?,
    )?;
    model::validate(&fields, &model).map_err(|e| RpcError::invalid_params(e.to_string()))?;
    board.resolve_links(ctx, &project, &mut fields)?;
    check_links(board, ctx, &project, &fields, None)?;
    number_older_tasks(board, ctx, &project)?;
    let mut full = model::defaults(&model);
    full.extend(fields);
    let key = super::keys::project_key(&project)?;
    if let Some(asked) = p.id.as_deref()
        && home::model::keys::parse_key(asked).is_some_and(|(k, _)| k == key)
    {
        return Err(RpcError::invalid_params(format!(
            "`{asked}` reads as a key of this project, so it cannot be a task id"
        ))
        .hint("Leave `id` out and the core picks one."));
    }
    let container = full.get("kind").and_then(Value::as_str) != Some("task");
    let id =
        p.id.unwrap_or_else(|| format!("{}-{}", if container { "e" } else { "t" }, random_hex()));
    let command = Command::Create {
        id: id.clone(),
        fields: full,
    };
    let (renamed, _) = applied(board.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
    let task = board.task(ctx, &project, renamed.as_deref().unwrap_or(&id))?;
    Ok(Created { task, renamed })
}

pub fn set(board: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<SetResult, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let id = board.resolve(ctx, &project, &p.id)?;
    board.check_holds(ctx, &project, &id)?;
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut fields = p.fields.unwrap_or_default();
    put(&mut fields, "status", p.status.map(|s| model.resolve(&s)));
    put(&mut fields, "title", p.title);
    put(&mut fields, "priority", p.priority);
    put(&mut fields, "assignee", p.assignee);
    admit_set(board, ctx, &project, &model, &mut fields, &[id.as_str()])?;
    let command = Command::Set {
        id: id.clone(),
        fields,
        base: p.base.unwrap_or_default(),
    };
    let (_, stale) = applied(board.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
    if command_sets_status(&command) {
        relations::after_set(board, ctx, &project, &model, &id)?;
    }
    Ok(SetResult {
        task: board.task(ctx, &project, &id)?,
        stale,
    })
}

/// Check fields to set on the tasks `ids` and make them the project's own:
/// statuses resolved, a duplicate closed, keys turned into ids, links
/// checked against each task.
pub(super) fn admit_set(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    model: &model::StatusModel,
    fields: &mut model::Fields,
    ids: &[&str],
) -> Result<(), RpcError> {
    if fields.is_empty() {
        return Err(
            RpcError::invalid_params("nothing to set").hint("Pass --status, --title, or --fields.")
        );
    }
    if fields.contains_key("number") {
        return Err(RpcError::invalid_params(
            "`number` is set by the core when a task is created",
        ));
    }
    resolve_status(fields, model);
    relations::close_duplicate(fields, model);
    estimate::admit(
        fields,
        &project_config(std::path::Path::new(&project.path))?,
    )?;
    model::validate(fields, model).map_err(|e| RpcError::invalid_params(e.to_string()))?;
    board.resolve_links(ctx, project, fields)?;
    for id in ids {
        check_links(board, ctx, project, fields, Some(id))?;
        relations::check_session_links(board, ctx, project, fields, id)?;
    }
    Ok(())
}

/// Number the tasks made before keys, oldest first, before a new task
/// takes the next number, so keys follow the order tasks were made in.
fn number_older_tasks(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<(), RpcError> {
    let older = ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            Ok(home::rules::numbers::any_unnumbered(state))
        })
    })?;
    if older {
        applied(board.submit(ctx, project, &cid_or_new(None), &Command::Number {})?)?;
    }
    Ok(())
}

fn command_sets_status(command: &Command) -> bool {
    matches!(command, Command::Set { fields, .. } if fields.contains_key("status"))
}

/// A status given as a common word (`in progress`) becomes the project's own.
fn resolve_status(fields: &mut model::Fields, model: &model::StatusModel) {
    if let Some(Value::String(status)) = fields.get_mut("status") {
        *status = model.resolve(status);
    }
}

/// Refuse a link that names no task: of the project, or for `parent`,
/// `milestone` and `initiatives`, of any board the caller may read.
fn check_links(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    fields: &model::Fields,
    own: Option<&str>,
) -> Result<(), RpcError> {
    if !links::LINKS.iter().any(|f| fields.contains_key(*f)) {
        return Ok(());
    }
    // Read before this board is, so no two boards are read at once.
    let mut elsewhere = std::collections::BTreeSet::new();
    for field in refs::ACROSS {
        let named: Vec<&str> = match fields.get(*field) {
            Some(Value::String(id)) => vec![id.as_str()],
            Some(Value::Array(ids)) => ids.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for id in named.into_iter().filter(|id| !id.trim().is_empty()) {
            if refs::resolve(board, ctx, project, id)?.is_some_and(|r| r.project != project.id) {
                elsewhere.insert(id.to_owned());
            }
        }
    }
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            links::check(fields, own, |field, id| {
                state.live(id).is_some()
                    || (refs::ACROSS.contains(&field) && elsewhere.contains(id))
            })
        })
    })
}

pub fn append(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &str,
    id: &str,
    kind: &str,
    entry: Value,
    cid: Option<String>,
) -> Result<Record, RpcError> {
    let project = Board::project(ctx, project)?;
    let id = &board.resolve(ctx, &project, id)?;
    let command = Command::Append {
        id: id.to_owned(),
        kind: kind.to_owned(),
        entry,
    };
    applied(board.submit(ctx, &project, &cid_or_new(cid), &command)?)?;
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let task = state
                .live(id)
                .ok_or_else(|| refused(Refusal::UnknownTask { id: id.to_owned() }))?;
            task.records
                .last()
                .cloned()
                .ok_or_else(|| RpcError::internal("the record was not kept"))
        })
    })
}

/// Run an import: every command in order, as the actor `import`. A record
/// whose task does not exist is counted as skipped, not dropped silently.
pub fn import(board: &Board, ctx: &Ctx<'_>, p: ImportParams) -> Result<Imported, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let from = p.from.unwrap_or_else(|| project.path.clone());
    let (mut summary, steps) = crate::methods::import::plan(std::path::Path::new(&from))?;
    for (cid, command) in steps {
        let ack = board.submit_as(ctx, &project, &cid, "import", &command)?;
        if let (Ack::Refused(_), Command::Append { kind, .. }) = (&ack, &command) {
            let count = match kind.as_str() {
                "comment" => &mut summary.comments,
                "finding" => &mut summary.findings,
                _ => &mut summary.ledger,
            };
            *count -= 1;
            summary.skipped += 1;
        }
    }
    Ok(summary)
}

pub fn matches(task: &TaskView, p: &ListParams, model: &model::StatusModel) -> bool {
    let text = |k: &str| task.fields.get(k).and_then(Value::as_str);
    let status = text("status").unwrap_or("");
    (p.all || !model.is_done(status))
        && p.status
            .as_deref()
            .is_none_or(|s| model.resolve(s) == status)
        && p.kind.as_deref().is_none_or(|k| text("kind") == Some(k))
        && p.parent
            .as_deref()
            .is_none_or(|v| text("parent") == Some(v))
        && p.milestone
            .as_deref()
            .is_none_or(|v| text("milestone") == Some(v))
        && p.assignee
            .as_deref()
            .is_none_or(|v| text("assignee") == Some(v))
        && p.label.as_deref().is_none_or(|l| {
            task.fields
                .get("labels")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|x| x == l))
        })
}
