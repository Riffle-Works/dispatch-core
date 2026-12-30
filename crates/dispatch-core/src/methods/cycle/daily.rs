//! The cycle timer: once the schedule says so, make the current and
//! upcoming cycles, close those that ended, and move their unfinished tasks
//! into the cycle that follows. `cycle.advance` runs it now.

use std::path::Path;

use home::cycles::Date;
use home::cycles::{self, Schedule, Span, iso};
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{read, stored};
use crate::homes::{project_config, status_model};
use crate::methods::collection;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;
use crate::methods::timed;

#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Advanced {
    /// Cycles made, by number.
    pub created: Vec<u64>,
    /// Cycles closed, by number.
    pub closed: Vec<u64>,
    /// Unfinished tasks moved into the next cycle.
    pub rolled_over: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AdvanceParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    project: String,
}

/// Bring `project`'s cycles up to `today`. Nothing happens when its config
/// has no `cycles:` block; running it twice in a day changes nothing.
pub fn advance(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    today: Date,
) -> Result<Advanced, RpcError> {
    let path = Path::new(&project.path);
    let Some(schedule) =
        Schedule::from_config(&project_config(path)?).map_err(RpcError::invalid_params)?
    else {
        return Ok(Advanced::default());
    };
    let spans: Vec<Span> = read(b, ctx, project, |s| {
        Ok(stored(s).iter().map(|c| c.span).collect())
    })?;
    let plan = cycles::plan(&schedule, &spans, today);
    let mut out = Advanced::default();
    for span in &plan.create {
        let value =
            json!({ "number": span.number, "start": iso(span.start), "end": iso(span.end) });
        collection::write(
            b,
            ctx,
            project,
            "cycle",
            &cycles::id_of(span.number),
            json!({ "op": "put", "value": value }),
        )?;
        out.created.push(span.number);
    }
    if plan.close.is_empty() {
        return Ok(out);
    }
    let model = status_model(path)?;
    let unfinished: Vec<(String, u64)> = read(b, ctx, project, |s| {
        Ok(s.tasks
            .iter()
            .filter(|(_, t)| !t.removed)
            .filter_map(|(id, t)| {
                let n = t.value("cycle").and_then(Value::as_u64)?;
                let status = t.value("status").and_then(Value::as_str).unwrap_or("");
                let done = matches!(model.kind_of(status), "completed" | "canceled");
                (plan.close.contains(&n) && !done).then(|| (id.clone(), n))
            })
            .collect())
    })?;
    for number in &plan.close {
        let moving: Vec<&String> = unfinished
            .iter()
            .filter(|(_, n)| n == number)
            .map(|(id, _)| id)
            .collect();
        if let Some(into) = plan.into {
            for id in &moving {
                ctx.kernel.call(
                    ctx.caller,
                    "task.set",
                    json!({ "project": project.id, "id": id, "fields": { "cycle": into } }),
                )?;
                out.rolled_over.push((*id).clone());
            }
        }
        let id = read(b, ctx, project, |s| {
            Ok(stored(s)
                .into_iter()
                .find(|c| c.span.number == *number)
                .map(|c| c.id))
        })?;
        if let Some(id) = id {
            let rolled = if plan.into.is_some() { moving.len() } else { 0 };
            let fields = json!({ "closed": true, "rolledOver": rolled });
            collection::write(
                b,
                ctx,
                project,
                "cycle",
                &id,
                json!({ "op": "patch", "fields": fields }),
            )?;
        }
        out.closed.push(*number);
    }
    Ok(out)
}

/// The timer's pass: every project this core keeps (`timed`). A failure is
/// logged, never fatal.
pub fn run_daily(kernel: &Kernel, board: &Board) {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    let Ok(projects) = kernel.read(project::all) else {
        return;
    };
    let today = cycles::today(kernel::now_ms());
    for project in projects.iter().filter(|p| timed::here(&ctx, board, p)) {
        // Cheap check first: the timer calls this every few seconds.
        let on = project_config(Path::new(&project.path))
            .is_ok_and(|c| Schedule::from_config(&c).is_ok_and(|s| s.is_some()));
        if !on {
            continue;
        }
        match advance(board, &ctx, project, today) {
            Ok(a) if a.created.is_empty() && a.closed.is_empty() => {}
            Ok(a) => crate::server::log(&format!(
                "cycles {}: made {:?}, closed {:?}, moved {} task(s)",
                project.id,
                a.created,
                a.closed,
                a.rolled_over.len()
            )),
            Err(e) => crate::server::log(&format!("cycles {}: {}", project.id, e.message)),
        }
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "cycle.advance",
            "Bring the project's cycles up to today now, as the daily timer does: make the \
             current and upcoming cycles, close those that ended and move their unfinished \
             tasks into the next.",
            move |ctx, p: AdvanceParams| {
                let project = Board::project(ctx, &p.project)?;
                advance(&b, ctx, &project, cycles::today(kernel::now_ms()))
            },
        )
        .cli_fills(&["project"]),
    );
}
