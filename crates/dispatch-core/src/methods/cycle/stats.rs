//! `cycle.stats` (H2): a cycle's burn-up, replayed from the project's log,
//! with how its scope changed since it started.

use std::path::Path;

use home::cycles::stats::{Day, Step, burn_up};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Map, Value};

use super::types::{CycleView, GetParams};
use super::{get, pick, read, stored, today};
use crate::homes::status_model;
use crate::methods::task::board::Board;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Stats {
    cycle: CycleView,
    /// Each day from the cycle's start to today (or its end), at the day's
    /// end in UTC.
    days: Vec<Day>,
    /// Tasks in it now less tasks in it at the end of its first day.
    scope_change: i64,
}

/// A log entry the burn-up reads.
struct Held {
    at_ms: i64,
    kind: String,
    task: String,
    fields: Map<String, Value>,
}

fn held(at_ms: i64, command: &Value) -> Option<Held> {
    let kind = command["type"].as_str()?;
    if !matches!(kind, "create" | "set" | "remove") {
        return None;
    }
    Some(Held {
        at_ms,
        kind: kind.to_owned(),
        task: command["id"].as_str()?.to_owned(),
        fields: command["fields"].as_object().cloned().unwrap_or_default(),
    })
}

fn stats(b: &Board, ctx: &Ctx<'_>, p: &GetParams) -> Result<Stats, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let model = status_model(Path::new(&project.path))?;
    let today = today();
    let span = read(b, ctx, &project, |s| {
        Ok(pick(&stored(s), &p.cycle, today).map(|c| c.span))
    })?
    .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no cycle `{}`", p.cycle)))?;
    let entries: Vec<Held> = b.read_replica(&project, |log| {
        let mut out = Vec::new();
        let mut after = 0;
        loop {
            let page = log.entries_after(after, 2000)?;
            let Some(last) = page.last() else { break };
            after = last.n;
            out.extend(page.iter().filter_map(|e| held(e.at_ms, &e.command)));
        }
        Ok(out)
    })?;
    let steps: Vec<Step<'_>> = entries
        .iter()
        .map(|e| match e.kind.as_str() {
            "remove" => Step::Removed {
                at_ms: e.at_ms,
                task: &e.task,
            },
            _ => Step::Fields {
                at_ms: e.at_ms,
                task: &e.task,
                fields: &e.fields,
            },
        })
        .collect();
    let days = burn_up(&steps, &span, today, &model);
    let cycle = get(
        b,
        ctx,
        &project.id,
        &super::types::Which::Number(span.number),
    )?
    .ok_or_else(|| RpcError::new(ErrorKind::NotFound, "the cycle went away"))?;
    let first = days.first().map_or(0, |d| d.scope);
    let scope_change =
        i64::try_from(cycle.scope).unwrap_or(i64::MAX) - i64::try_from(first).unwrap_or(0);
    Ok(Stats {
        cycle,
        days,
        scope_change,
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "cycle.stats",
            "A cycle's burn-up: for each day so far, its scope and how many of its tasks were \
             started and completed (in tasks and estimate points), from the project's history.",
            move |ctx, p: GetParams| stats(&b, ctx, &p),
        )
        .positional(&["cycle"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(render),
    );
    table.open_to_phone("cycle.stats");
}

fn render(v: &Value) -> String {
    let mut lines = vec![super::types::render_one(&v["cycle"])];
    for d in v["days"].as_array().into_iter().flatten() {
        lines.push(format!(
            "{}  scope {:>3}  started {:>3}  done {:>3}",
            d["date"].as_str().unwrap_or(""),
            d["scope"],
            d["started"],
            d["completed"]
        ));
    }
    lines.join("\n")
}
