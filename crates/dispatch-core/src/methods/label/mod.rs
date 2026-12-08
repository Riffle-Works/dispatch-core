//! Labels: `label.list`, `label.create`, `label.set`, `label.archive`,
//! `label.merge` and `label.apply` over the `label` collection, whose rules
//! are `home::labels`. Tasks keep labels as names, so a rename or a merge
//! relabels every task that carries the old name, through `task.set`.
//!
//! Also the project's statuses (D2): `statuses`.
//!
//! Owned by lane D (D1, D2) of `docs/plans/2026-12-06-linear-parity.md`.
//! A collection changes only through `methods::collection::write`.

mod statuses;
#[cfg(test)]
mod tests;
mod types;

use home::labels;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::{Board, random_hex};
use types::{
    ApplyParams, ArchiveParams, CreateParams, LabelEntry, LabelList, ListParams, MergeParams,
    Merged, SetParams, Unregistered,
};

/// A label by id, or by name (ignoring case), groups included.
fn resolve(board: &home::Board, key: &str) -> Option<(String, Value)> {
    labels::live(board)
        .find(|(id, _)| *id == key)
        .or_else(|| {
            labels::live(board).find(|(_, item)| {
                item.value["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(key))
            })
        })
        .map(|(id, item)| (id.to_owned(), item.value.clone()))
}

fn read<T>(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    f: impl FnOnce(&home::Board) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    ctx.kernel
        .read(|conn| b.read(conn, project, |state, _| f(state)))
}

fn found(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    key: &str,
) -> Result<(String, Value), RpcError> {
    read(b, ctx, project, |state| Ok(resolve(state, key)))?
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no label `{key}`")))
}

fn list(b: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<LabelList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    read(b, ctx, &project, |state| {
        let mut uses: Vec<(String, usize)> = Vec::new();
        for task in state.tasks.values().filter(|t| !t.removed) {
            for name in task_labels(task) {
                match uses.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                    Some((_, n)) => *n += 1,
                    None => uses.push((name, 1)),
                }
            }
        }
        let count = |name: &str| {
            uses.iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map_or(0, |(_, n)| *n)
        };
        let mut entries: Vec<LabelEntry> = labels::live(state)
            .map(|(id, item)| LabelEntry::of(id, &item.value, count))
            .filter(|l| p.archived || !l.archived)
            .collect();
        entries.sort_by_key(|l| (l.parent.clone(), l.name.to_lowercase()));
        let unregistered = uses
            .iter()
            .filter(|(n, _)| labels::named(state, n).is_none())
            .map(|(name, uses)| Unregistered {
                name: name.clone(),
                uses: *uses,
            })
            .collect();
        Ok(LabelList {
            labels: entries,
            unregistered,
        })
    })
}

fn task_labels(task: &home::Task) -> Vec<String> {
    task.value("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn write(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    id: &str,
    op: Value,
) -> Result<LabelEntry, RpcError> {
    let item = collection::write(b, ctx, project, "label", id, op)?;
    let uses = read(b, ctx, project, |state| {
        let name = item.value["name"].as_str().unwrap_or("");
        Ok(state
            .tasks
            .values()
            .filter(|t| !t.removed)
            .filter(|t| task_labels(t).iter().any(|l| l.eq_ignore_ascii_case(name)))
            .count())
    })?;
    Ok(LabelEntry::of(id, &item.value, |_| uses))
}

/// A group named by id or name, as its id.
fn group_id(b: &Board, ctx: &Ctx<'_>, project: &Project, key: &str) -> Result<String, RpcError> {
    let (id, value) = found(b, ctx, project, key)?;
    if value["group"] != true {
        return Err(RpcError::invalid_params(format!(
            "`{key}` is not a label group"
        )));
    }
    Ok(id)
}

fn create(b: &Board, ctx: &Ctx<'_>, p: CreateParams) -> Result<LabelEntry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let mut value = Map::new();
    value.insert("name".into(), Value::from(p.name));
    if let Some(parent) = p.parent.as_deref() {
        value.insert(
            "parent".into(),
            Value::from(group_id(b, ctx, &project, parent)?),
        );
    }
    for (k, v) in [
        ("color", p.color.map(Value::from)),
        ("description", p.description.map(Value::from)),
        ("group", p.group.then_some(Value::Bool(true))),
        ("exclusive", p.exclusive.then_some(Value::Bool(true))),
    ] {
        if let Some(v) = v {
            value.insert(k.into(), v);
        }
    }
    let id = p.id.unwrap_or_else(|| format!("l-{}", random_hex()));
    write(
        b,
        ctx,
        &project,
        &id,
        json!({ "op": "put", "value": value }),
    )
}

fn set(b: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<LabelEntry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, before) = found(b, ctx, &project, &p.id)?;
    let mut fields = Map::new();
    if let Some(parent) = p.parent.as_deref() {
        let parent = if parent.is_empty() {
            Value::Null
        } else {
            Value::from(group_id(b, ctx, &project, parent)?)
        };
        fields.insert("parent".into(), parent);
    }
    for (k, v) in [
        ("name", p.name.clone().map(Value::from)),
        ("color", p.color.map(Value::from)),
        ("description", p.description.map(Value::from)),
        ("exclusive", p.exclusive.map(Value::Bool)),
    ] {
        if let Some(v) = v {
            fields.insert(k.into(), v);
        }
    }
    let entry = write(
        b,
        ctx,
        &project,
        &id,
        json!({ "op": "patch", "fields": fields }),
    )?;
    let old = before["name"].as_str().unwrap_or("");
    if let Some(new) = p.name.as_deref()
        && before["group"] != true
        && old != new
    {
        relabel_all(b, ctx, &project, old, new)?;
    }
    Ok(entry)
}

/// Replace `from` with `into` on every task carrying it, archived and done
/// ones too. Answers the tasks changed.
fn relabel_all(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    from: &str,
    into: &str,
) -> Result<Vec<String>, RpcError> {
    let changes: Vec<(String, Vec<String>)> = read(b, ctx, project, |state| {
        Ok(state
            .tasks
            .iter()
            .filter(|(_, t)| !t.removed)
            .filter_map(|(id, t)| Some((id.clone(), labels::relabel(&task_labels(t), from, into)?)))
            .collect())
    })?;
    for (id, labels) in &changes {
        ctx.kernel.call(
            ctx.caller,
            "task.set",
            json!({ "project": project.id, "id": id, "fields": { "labels": labels } }),
        )?;
    }
    Ok(changes.into_iter().map(|(id, _)| id).collect())
}

fn merge(b: &Board, ctx: &Ctx<'_>, p: &MergeParams) -> Result<Merged, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (from_id, from_name) = match read(b, ctx, &project, |s| Ok(resolve(s, &p.from)))? {
        Some((_, v)) if v["group"] == true => {
            return Err(RpcError::invalid_params("merge labels, not groups"));
        }
        Some((id, v)) => (Some(id), v["name"].as_str().unwrap_or(&p.from).to_owned()),
        None => (None, p.from.clone()),
    };
    let into = match read(b, ctx, &project, |s| Ok(resolve(s, &p.into)))? {
        Some((_, v)) if v["group"] == true => {
            return Err(RpcError::invalid_params("merge into a label, not a group"));
        }
        Some((_, v)) => v["name"].as_str().unwrap_or(&p.into).to_owned(),
        None => p.into.clone(),
    };
    if from_name.eq_ignore_ascii_case(&into) {
        return Err(RpcError::invalid_params("a label cannot merge into itself"));
    }
    let relabeled = relabel_all(b, ctx, &project, &from_name, &into)?;
    if let Some(id) = from_id {
        collection::write(b, ctx, &project, "label", &id, json!({ "op": "remove" }))?;
    }
    Ok(Merged { into, relabeled })
}

fn apply(b: &Board, ctx: &Ctx<'_>, p: &ApplyParams) -> Result<Value, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let labels = read(b, ctx, &project, |state| {
        let task = state
            .live(&p.task)
            .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no task `{}`", p.task)))?;
        Ok(labels::apply(
            state,
            &task_labels(task),
            p.add.as_deref().unwrap_or_default(),
            p.remove.as_deref().unwrap_or_default(),
        ))
    })?;
    ctx.kernel.call(
        ctx.caller,
        "task.set",
        json!({ "project": project.id, "id": p.task, "fields": { "labels": labels } }),
    )
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "label.list",
            "The project's labels and groups, with how many tasks carry each, and the names \
             tasks carry that are not registered.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_list),
    );
    let b = board.clone();
    table.add(
        method(
            "label.create",
            "Register a label, or a group of labels (`--group`; `--exclusive` lets a task carry \
             only one of them).",
            move |ctx, p: CreateParams| create(&b, ctx, p),
        )
        .positional(&["name"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "label.set",
            "Change a label's name, colour, description or group. A new name relabels every \
             task that carries the old one.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "label.archive",
            "Archive a label (or bring it back with `--archived false`). Tasks keep it.",
            move |ctx, p: ArchiveParams| {
                let project = Board::project(ctx, &p.project)?;
                let (id, _) = found(&b, ctx, &project, &p.id)?;
                let op =
                    json!({ "op": "patch", "fields": { "archived": p.archived.unwrap_or(true) } });
                write(&b, ctx, &project, &id, op)
            },
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "label.merge",
            "Merge one label into another: every task carrying `from` carries `into` instead, \
             and `from` leaves the registry.",
            move |ctx, p: MergeParams| merge(&b, ctx, &p),
        )
        .positional(&["from", "into"])
        .cli_fills(&["project"])
        .render(|v| {
            format!(
                "Relabelled {} task(s) to {}.",
                v["relabeled"].as_array().map_or(0, Vec::len),
                v["into"].as_str().unwrap_or("")
            )
        }),
    );
    let b = board.clone();
    table.add(
        method(
            "label.apply",
            "Add and remove labels on a task. A label from a single-select group replaces the \
             group's other labels.",
            move |ctx, p: ApplyParams| apply(&b, ctx, &p),
        )
        .positional(&["task"])
        .cli_fills(&["project"])
        .access(Access::Session),
    );
    table.open_to_phone("label.list");
    statuses::register(table, board);
}
