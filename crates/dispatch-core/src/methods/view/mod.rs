//! Saved views: `view.create`, `view.list`, `view.get`, `view.set`,
//! `view.remove` and `view.run`.
//!
//! A team view is an item of the project's `view` collection, so every
//! teammate sees it; it changes only through `methods::collection::write`.
//! A personal view lives in this machine's database (`personal`) and
//! follows the person to their other machines, never into a line. Both
//! hold the same value, checked by `home::views::check`.
//!
//! Owned by lane B (B3) of `docs/plans/2026-12-06-linear-parity.md`.

pub(crate) mod personal;
#[cfg(test)]
mod tests;
mod types;

use home::query::Query;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::methods::collection;
use crate::methods::query::run::{self, Answer, Over};
use crate::methods::task::board::{Board, random_hex};
use types::{
    CreateParams, IdParams, RunParams, Scope, SetParams, ViewEntry, ViewList, ViewListParams,
};

fn invalid(refuse: &home::collection::Refuse) -> RpcError {
    RpcError::invalid_params(refuse.reason.clone())
}

fn personal_entry(r: &personal::Record) -> ViewEntry {
    ViewEntry {
        id: r.id.clone(),
        scope: Scope::Personal,
        project: r.value["project"].as_str().map(str::to_owned),
        name: r.value["name"].as_str().unwrap_or("").to_owned(),
        value: r.value.clone(),
        updated_ms: r.updated_ms,
    }
}

fn team_entry(item: &collection::CollectionItem) -> ViewEntry {
    ViewEntry {
        id: item.id.clone(),
        scope: Scope::Team,
        project: Some(item.project.clone()),
        name: item.item.value["name"].as_str().unwrap_or("").to_owned(),
        value: item.item.value.clone(),
        updated_ms: item.item.updated_ms,
    }
}

fn over(project: Option<&str>) -> Over<'_> {
    project.map_or(Over::Every, Over::One)
}

/// Every view the caller can see: team views of the project (or of every
/// project), and their personal views.
fn list(board: &Board, ctx: &Ctx<'_>, project: Option<&str>) -> Result<Vec<ViewEntry>, RpcError> {
    let mut out = Vec::new();
    for p in run::readable(ctx, &over(project))? {
        let items = ctx
            .kernel
            .read(|conn| collection::items(board, conn, &p, "view"))?;
        out.extend(items.iter().map(team_entry));
    }
    if !crate::methods::caller::is_session(ctx) {
        let mine = ctx.kernel.read(|conn| personal::all(conn, "view", false))?;
        out.extend(mine.iter().map(personal_entry));
    }
    out.sort_by_key(|v| v.name.to_lowercase());
    Ok(out)
}

/// A view by id: a personal one of this machine's, else a team view.
fn find(
    board: &Board,
    ctx: &Ctx<'_>,
    id: &str,
    project: Option<&str>,
) -> Result<ViewEntry, RpcError> {
    if !crate::methods::caller::is_session(ctx)
        && let Some(r) = ctx.kernel.read(|conn| personal::get(conn, "view", id))?
        && !r.removed
    {
        return Ok(personal_entry(&r));
    }
    list(board, ctx, project)?
        .into_iter()
        .find(|v| v.id == id && v.scope == Scope::Team)
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no view `{id}`")))
}

fn create(board: &Board, ctx: &Ctx<'_>, p: CreateParams) -> Result<ViewEntry, RpcError> {
    let mut value = Map::new();
    value.insert("name".into(), Value::from(p.name));
    let mut query = p.query.unwrap_or_default();
    if p.q.is_some() {
        query.q = p.q;
    }
    value.insert(
        "query".into(),
        serde_json::to_value(query).unwrap_or_default(),
    );
    value.insert("owner".into(), Value::from(run::me(board, ctx)?));
    for (k, v) in [
        ("display", p.display),
        ("icon", p.icon.map(Value::from)),
        ("color", p.color.map(Value::from)),
        ("description", p.description.map(Value::from)),
    ] {
        if let Some(v) = v {
            value.insert(k.into(), v);
        }
    }
    let id = p.id.unwrap_or_else(|| format!("v-{}", random_hex()));
    match p.scope.unwrap_or(Scope::Personal) {
        Scope::Team => {
            let key = p.project.as_deref().ok_or_else(|| {
                RpcError::invalid_params("a team view belongs to a project; name one")
            })?;
            let project = Board::project(ctx, key)?;
            let op = json!({ "op": "put", "value": value });
            let item = collection::write(board, ctx, &project, "view", &id, op)?;
            Ok(team_entry(&collection::CollectionItem {
                project: project.id,
                kind: "view".into(),
                id,
                item,
            }))
        }
        Scope::Personal => {
            if crate::methods::caller::is_session(ctx) {
                return Err(crate::methods::caller::personal_refused());
            }
            if let Some(key) = p.project.as_deref().filter(|_| !p.everywhere) {
                value.insert(
                    "project".into(),
                    Value::from(Board::project_to_read(ctx, key)?.id),
                );
            }
            home::views::check(&value).map_err(|e| invalid(&e))?;
            let r = personal::save(board, ctx, record(&id, Value::Object(value), false))?;
            Ok(personal_entry(&r))
        }
    }
}

fn record(id: &str, value: Value, removed: bool) -> personal::Record {
    personal::Record {
        kind: "view".into(),
        id: id.to_owned(),
        value,
        updated_ms: kernel::now_ms(),
        removed,
    }
}

fn set(board: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<ViewEntry, RpcError> {
    let found = find(board, ctx, &p.id, p.project.as_deref())?;
    let mut fields = Map::new();
    if let Some(name) = p.name {
        fields.insert("name".into(), Value::from(name));
    }
    if p.query.is_some() || p.q.is_some() {
        let mut query: Query = match p.query {
            Some(q) => q,
            None => serde_json::from_value(found.value["query"].clone()).unwrap_or_default(),
        };
        if p.q.is_some() {
            query.q = p.q;
        }
        fields.insert(
            "query".into(),
            serde_json::to_value(query).unwrap_or_default(),
        );
    }
    for (k, v) in [
        ("display", p.display),
        ("icon", p.icon.map(Value::from)),
        ("color", p.color.map(Value::from)),
        ("description", p.description.map(Value::from)),
    ] {
        if let Some(v) = v {
            fields.insert(k.into(), v);
        }
    }
    let entry = found;
    match entry.scope {
        Scope::Team => {
            let project = Board::project(ctx, entry.project.as_deref().unwrap_or_default())?;
            let op = json!({ "op": "patch", "fields": fields });
            let item = collection::write(board, ctx, &project, "view", &entry.id, op)?;
            Ok(team_entry(&collection::CollectionItem {
                project: project.id,
                kind: "view".into(),
                id: entry.id,
                item,
            }))
        }
        Scope::Personal => {
            let mut value = entry.value.as_object().cloned().unwrap_or_default();
            value.extend(fields);
            home::views::check(&value).map_err(|e| invalid(&e))?;
            let r = personal::save(board, ctx, record(&entry.id, Value::Object(value), false))?;
            Ok(personal_entry(&r))
        }
    }
}

fn remove(board: &Board, ctx: &Ctx<'_>, p: &IdParams) -> Result<ViewEntry, RpcError> {
    let entry = find(board, ctx, &p.id, p.project.as_deref())?;
    match entry.scope {
        Scope::Team => {
            let project = Board::project(ctx, entry.project.as_deref().unwrap_or_default())?;
            let op = json!({ "op": "remove" });
            collection::write(board, ctx, &project, "view", &entry.id, op)?;
        }
        Scope::Personal => {
            personal::save(board, ctx, record(&entry.id, entry.value.clone(), true))?;
        }
    }
    Ok(entry)
}

/// Run a view's query: over its project, or every project when it names
/// none (a personal view made outside a project).
fn run_view(board: &Board, ctx: &Ctx<'_>, p: &RunParams) -> Result<Answer, RpcError> {
    let entry = find(board, ctx, &p.id, p.project.as_deref())?;
    let query: Query = serde_json::from_value(entry.value["query"].clone())
        .map_err(|e| RpcError::internal(format!("view `{}`'s query: {e}", entry.id)))?;
    let over = match entry.project.as_deref() {
        Some(project) => Over::One(project),
        None => Over::Every,
    };
    let limit = p.limit.map(|n| n as usize);
    Ok(run::run(board, ctx, &over, &query, limit)?.0)
}

/// Add the view methods, and the personal store's.
pub fn register(table: &mut MethodTable, board: &Board) {
    personal::register(table, board);
    let b = board.clone();
    table.add(
        method(
            "view.create",
            "Save a view: a name and a `task.query` query, with how to show it.\n\nA \
             personal view (the default) is yours and follows you to your other machines; a \
             team view is in the project for every teammate.",
            move |ctx, p: CreateParams| create(&b, ctx, p),
        )
        .positional(&["name", "q"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "view.list",
            "Your views: the project's team views (every project's when none is named) and \
             your personal ones.",
            move |ctx, p: ViewListParams| {
                Ok(ViewList {
                    views: list(&b, ctx, p.project.as_deref())?,
                })
            },
        )
        .cli_fills(&["project"])
        .access(kernel::methods::Access::Session)
        .render(types::render_list),
    );
    let b = board.clone();
    table.add(
        method("view.get", "Show one view.", move |ctx, p: IdParams| {
            find(&b, ctx, &p.id, p.project.as_deref())
        })
        .positional(&["id"])
        .cli_fills(&["project"])
        .access(kernel::methods::Access::Session)
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "view.set",
            "Change a view's name, query or display.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method("view.remove", "Remove a view.", move |ctx, p: IdParams| {
            remove(&b, ctx, &p)
        })
        .positional(&["id"])
        .cli_fills(&["project"])
        .render(|v| format!("Removed {}.", v["id"].as_str().unwrap_or(""))),
    );
    let b = board.clone();
    table.add(
        method(
            "view.run",
            "Run a saved view: its tasks, groups and counts, as `task.query` answers.",
            move |ctx, p: RunParams| run_view(&b, ctx, &p),
        )
        .positional(&["id"])
        .cli_fills(&["project"])
        .access(kernel::methods::Access::Session)
        .render(crate::methods::query::render_answer),
    );
    for name in ["view.list", "view.get", "view.run"] {
        table.open_to_phone(name);
    }
}
