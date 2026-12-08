//! Templates: `template.list`, `template.get`, `template.create`,
//! `template.set`, `template.remove` and `template.use` over the `template`
//! collection, whose rules are `home::templates`. `template.use` creates the
//! task and its sub-tasks through `task.create`.
//!
//! Recurring tasks (L2) are in `recur`: the daily timer calls `run_daily`.
//!
//! Owned by lane L (L1, L2) of `docs/plans/2026-12-06-linear-parity.md`.
//! A collection changes only through `methods::collection::write`.

mod recur;
#[cfg(test)]
mod tests;
mod types;

use home::templates;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::{Board, random_hex};
use types::{
    CreateParams, GetParams, ListParams, SetParams, TemplateEntry, TemplateList, UseParams, Used,
};

pub use recur::run_daily;

/// The keys `task.create` takes by name; every other field goes in its
/// `fields`.
const NAMED: &[&str] = &[
    "title",
    "body",
    "status",
    "kind",
    "priority",
    "labels",
    "blockedBy",
    "writes",
    "assignee",
];

fn read<T>(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    f: impl FnOnce(&home::Board) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    ctx.kernel
        .read(|conn| b.read(conn, project, |state, _| f(state)))
}

/// A template by id or name (ignoring case); with no key, the default.
fn resolve(board: &home::Board, key: Option<&str>) -> Option<(String, Value)> {
    let found = match key {
        None => templates::live(board).find(|(_, t)| t.value["default"] == true),
        Some(key) => templates::live(board)
            .find(|(id, _)| *id == key)
            .or_else(|| {
                templates::live(board).find(|(_, t)| {
                    t.value["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(key))
                })
            }),
    };
    found.map(|(id, t)| (id.to_owned(), t.value.clone()))
}

fn found(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    key: Option<&str>,
) -> Result<(String, Value), RpcError> {
    read(b, ctx, project, |s| Ok(resolve(s, key)))?.ok_or_else(|| {
        let what = key.map_or("no default template".to_owned(), |k| {
            format!("no template `{k}`")
        });
        RpcError::new(ErrorKind::NotFound, what)
    })
}

fn list(b: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<TemplateList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    read(b, ctx, &project, |state| {
        let mut templates: Vec<TemplateEntry> = templates::live(state)
            .map(|(id, t)| TemplateEntry::of(id, &t.value))
            .collect();
        templates.sort_by_key(|t| t.name.to_lowercase());
        Ok(TemplateList { templates })
    })
}

fn write(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    id: &str,
    op: Value,
) -> Result<TemplateEntry, RpcError> {
    let item = collection::write(b, ctx, project, "template", id, op)?;
    Ok(TemplateEntry::of(id, &item.value))
}

fn create(b: &Board, ctx: &Ctx<'_>, p: CreateParams) -> Result<TemplateEntry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let mut value = Map::new();
    value.insert("name".into(), Value::from(p.name));
    value.insert("fields".into(), Value::Object(p.fields));
    for (k, v) in [
        ("description", p.description.map(Value::from)),
        ("children", p.children.map(Value::from)),
        ("default", p.default.then_some(Value::Bool(true))),
        ("schedule", p.schedule),
    ] {
        if let Some(v) = v {
            value.insert(k.into(), v);
        }
    }
    let id = p.id.unwrap_or_else(|| format!("tp-{}", random_hex()));
    write(
        b,
        ctx,
        &project,
        &id,
        json!({ "op": "put", "value": value }),
    )
}

fn set(b: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<TemplateEntry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, _) = found(b, ctx, &project, Some(&p.id))?;
    let mut fields = Map::new();
    for (k, v) in [
        ("name", p.name.map(Value::from)),
        ("description", p.description.map(Value::from)),
        ("fields", p.fields.map(Value::Object)),
        ("children", p.children.map(Value::from)),
        ("default", p.default.map(Value::Bool)),
        ("schedule", p.schedule),
    ] {
        if let Some(v) = v {
            fields.insert(k.into(), v);
        }
    }
    write(
        b,
        ctx,
        &project,
        &id,
        json!({ "op": "patch", "fields": fields }),
    )
}

/// `task.create`'s params for `fields`, under `parent`, sent once per `cid`.
fn create_params(
    project: &str,
    fields: Map<String, Value>,
    parent: Option<&str>,
    cid: &str,
) -> Value {
    let mut params = Map::new();
    let mut rest = Map::new();
    for (k, v) in fields {
        if NAMED.contains(&k.as_str()) {
            params.insert(k, v);
        } else {
            rest.insert(k, v);
        }
    }
    params.insert("project".into(), Value::from(project));
    params.insert("cid".into(), Value::from(cid));
    if let Some(parent) = parent {
        params.insert("parent".into(), Value::from(parent));
    }
    if !rest.is_empty() {
        params.insert("fields".into(), Value::Object(rest));
    }
    Value::Object(params)
}

/// Create a task, and its sub-tasks, from `template`. `cid` makes it
/// happen once however often it is sent.
fn make(
    ctx: &Ctx<'_>,
    project: &Project,
    template: &Value,
    over: Option<&Map<String, Value>>,
    parent: Option<&str>,
    date: &str,
    cid: &str,
) -> Result<Used, RpcError> {
    let fields = templates::fill(&template["fields"], over, date);
    let made = ctx.kernel.call(
        ctx.caller,
        "task.create",
        create_params(&project.id, fields, parent, cid),
    )?;
    let task = made["task"]["id"].as_str().unwrap_or_default().to_owned();
    let mut children = Vec::new();
    for (i, child) in template["children"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let fields = templates::fill(child, None, date);
        let made = ctx.kernel.call(
            ctx.caller,
            "task.create",
            create_params(&project.id, fields, Some(&task), &format!("{cid}-{i}")),
        )?;
        children.push(made["task"]["id"].as_str().unwrap_or_default().to_owned());
    }
    Ok(Used { task, children })
}

fn use_template(b: &Board, ctx: &Ctx<'_>, p: UseParams) -> Result<Used, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (_, template) = found(b, ctx, &project, p.template.as_deref())?;
    let mut over = p.fields.unwrap_or_default();
    if let Some(title) = p.title {
        over.insert("title".into(), Value::from(title));
    }
    let date = templates::iso(templates::today(kernel::now_ms()));
    let cid = p.cid.unwrap_or_else(|| format!("tpl-{}", random_hex()));
    make(
        ctx,
        &project,
        &template,
        Some(&over),
        p.parent.as_deref(),
        &date,
        &cid,
    )
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "template.list",
            "The project's task templates, with each one's schedule if it recurs.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_list),
    );
    let b = board.clone();
    table.add(
        method(
            "template.get",
            "One template, by id or name; with none, the project's default.",
            move |ctx, p: GetParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let (id, value) = found(&b, ctx, &project, p.id.as_deref())?;
                Ok(TemplateEntry::of(&id, &value))
            },
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "template.create",
            "Save a task template: the new task's fields, its sub-tasks, whether it is the \
             default, and a schedule to make one every day, week or month.",
            move |ctx, p: CreateParams| create(&b, ctx, p),
        )
        .positional(&["name"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "template.set",
            "Change a template. `schedule: null` stops it recurring.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "template.remove",
            "Remove a template. Tasks made from it stay.",
            move |ctx, p: GetParams| {
                let project = Board::project(ctx, &p.project)?;
                let key =
                    p.id.as_deref()
                        .ok_or_else(|| RpcError::invalid_params("name the template"))?;
                let (id, _) = found(&b, ctx, &project, Some(key))?;
                write(&b, ctx, &project, &id, json!({ "op": "remove" }))
            },
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(|v| format!("Removed {}.", v["name"].as_str().unwrap_or(""))),
    );
    let b = board.clone();
    table.add(
        method(
            "template.use",
            "Create a task, and its sub-tasks, from a template (the default when none is \
             named). `title` and `fields` override the template's.",
            move |ctx, p: UseParams| use_template(&b, ctx, p),
        )
        .positional(&["template"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(|v| {
            format!(
                "Created {} with {} sub-task(s).",
                v["task"].as_str().unwrap_or(""),
                v["children"].as_array().map_or(0, Vec::len)
            )
        }),
    );
    recur::register(table, board);
    table.open_to_phone("template.list");
}
