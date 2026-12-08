//! Cycles: `cycle.list`, `cycle.get`, `cycle.current`, `cycle.set`,
//! `cycle.assign`, `cycle.advance` and `cycle.stats` over the `cycle`
//! collection, whose rules and schedule are `home::cycles`. The core's daily
//! timer calls `run_daily`, which makes and closes cycles as the project's
//! `cycles:` config says and rolls unfinished tasks forward.
//!
//! Owned by lane H (H1, H2) of `docs/plans/2026-12-06-linear-parity.md`.
//! A collection changes only through `methods::collection::write`.

mod daily;
mod stats;
#[cfg(test)]
mod tests;
mod types;

use std::path::Path;

use home::cycles::Date;
use home::cycles::{self, Span};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::homes::status_model;
use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::Board;
use types::{AssignParams, CycleList, CycleView, GetParams, ListParams, SetParams, Which};

pub use daily::run_daily;

/// A cycle as stored, with its id.
struct Stored {
    id: String,
    span: Span,
    value: Value,
}

fn stored(board: &home::Board) -> Vec<Stored> {
    let mut all: Vec<Stored> = cycles::live(board)
        .filter_map(|(id, item)| {
            Some(Stored {
                id: id.to_owned(),
                span: Span::of(&item.value)?,
                value: item.value.clone(),
            })
        })
        .collect();
    all.sort_by_key(|c| c.span.number);
    all
}

/// The cycle `which` names on `today`.
fn pick<'c>(all: &'c [Stored], which: &Which, today: Date) -> Option<&'c Stored> {
    let current = all.iter().position(|c| c.span.holds(today));
    let first_after = || all.iter().position(|c| c.span.start > today);
    let last_before = || all.iter().rposition(|c| c.span.end < today);
    let at = match which {
        Which::Number(n) => all.iter().position(|c| c.span.number == *n),
        Which::Word(w) => match w.as_str() {
            "current" => current,
            "next" | "upcoming" => match current {
                Some(i) => Some(i + 1).filter(|i| *i < all.len()),
                None => first_after(),
            },
            "previous" | "last" => match current {
                Some(i) => i.checked_sub(1),
                None => last_before(),
            },
            id => all.iter().position(|c| c.id == id),
        },
    };
    at.map(|i| &all[i])
}

/// Each cycle's tasks: live ones whose `cycle` is its number.
fn view(
    c: &Stored,
    board: &home::Board,
    model: &home::model::StatusModel,
    today: Date,
) -> CycleView {
    let mut v = CycleView::of(&c.id, &c.value, &c.span, today);
    for task in board.tasks.values().filter(|t| !t.removed) {
        if task.value("cycle").and_then(Value::as_u64) != Some(c.span.number) {
            continue;
        }
        let status = task.value("status").and_then(Value::as_str).unwrap_or("");
        match model.kind_of(status) {
            "canceled" => continue,
            "completed" => v.completed += 1,
            "started" => v.started += 1,
            _ => {}
        }
        v.scope += 1;
    }
    v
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

fn today() -> Date {
    cycles::today(kernel::now_ms())
}

fn list(b: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<CycleList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let model = status_model(Path::new(&project.path))?;
    let today = today();
    read(b, ctx, &project, |state| {
        let cycles = stored(state)
            .iter()
            .map(|c| view(c, state, &model, today))
            .filter(|c| p.closed || !c.closed)
            .collect();
        Ok(CycleList { cycles })
    })
}

fn get(b: &Board, ctx: &Ctx<'_>, key: &str, which: &Which) -> Result<Option<CycleView>, RpcError> {
    let project = Board::project_to_read(ctx, key)?;
    let model = status_model(Path::new(&project.path))?;
    let today = today();
    read(b, ctx, &project, |state| {
        let all = stored(state);
        Ok(pick(&all, which, today).map(|c| {
            let mut v = view(c, state, &model, today);
            v.tasks = Some(
                state
                    .tasks
                    .iter()
                    .filter(|(_, t)| !t.removed)
                    .filter(|(_, t)| {
                        t.value("cycle").and_then(Value::as_u64) == Some(c.span.number)
                    })
                    .map(|(id, _)| id.clone())
                    .collect(),
            );
            v
        }))
    })
}

fn found(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    which: &Which,
) -> Result<(String, u64), RpcError> {
    let today = today();
    read(b, ctx, project, |state| {
        Ok(pick(&stored(state), which, today).map(|c| (c.id.clone(), c.span.number)))
    })?
    .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no cycle `{which}`")))
}

fn set(b: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<Option<CycleView>, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, number) = found(b, ctx, &project, &p.cycle)?;
    let mut fields = Map::new();
    for (k, v) in [("name", p.name), ("description", p.description)] {
        if let Some(v) = v {
            fields.insert(
                k.into(),
                if v.is_empty() {
                    Value::Null
                } else {
                    Value::from(v)
                },
            );
        }
    }
    collection::write(
        b,
        ctx,
        &project,
        "cycle",
        &id,
        json!({ "op": "patch", "fields": fields }),
    )?;
    get(b, ctx, &project.id, &Which::Number(number))
}

fn assign(b: &Board, ctx: &Ctx<'_>, p: &AssignParams) -> Result<Value, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let number = match &p.cycle {
        None => Value::Null,
        Some(which) => Value::from(found(b, ctx, &project, which)?.1),
    };
    ctx.kernel.call(
        ctx.caller,
        "task.set",
        json!({ "project": project.id, "id": p.task, "fields": { "cycle": number } }),
    )
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "cycle.list",
            "The project's cycles in order, each with its days, whether it is past, current or \
             upcoming, and how many of its tasks are started and completed.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_list),
    );
    let b = board.clone();
    table.add(
        method(
            "cycle.get",
            "One cycle (by number, id, or `current`, `next` or `previous`) with its tasks' ids. \
             Null when there is no such cycle.",
            move |ctx, p: GetParams| get(&b, ctx, &p.project, &p.cycle),
        )
        .positional(&["cycle"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "cycle.current",
            "The cycle that holds today, or null.",
            move |ctx, p: types::ProjectParams| {
                get(&b, ctx, &p.project, &Which::Word("current".into()))
            },
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "cycle.set",
            "Name or describe a cycle (an empty text clears it).",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["cycle"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "cycle.assign",
            "Put a task in a cycle (by number, or `current` or `next`), or take it out with no \
             cycle. Sets the task's `cycle` field to the cycle's number.",
            move |ctx, p: AssignParams| assign(&b, ctx, &p),
        )
        .positional(&["task", "cycle"])
        .cli_fills(&["project"])
        .access(Access::Session),
    );
    daily::register(table, board);
    stats::register(table, board);
    table.open_to_phone("cycle.list");
    table.open_to_phone("cycle.current");
}
