//! Recurring tasks (L2): each template with a `schedule` makes its task on
//! the day the schedule falls on, once. The daily timer calls `run_daily`;
//! `template.run` does the same pass now.
//!
//! A made task's command id is the template's id and the day, so a pass
//! cut short and run again makes the task once; `lastRun` then records the
//! day so the next pass skips it.

use home::templates::{self, Date, Recurrence, due, iso};
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{make, read};
use crate::methods::collection;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;
use crate::methods::timed;

#[derive(Debug, Serialize, JsonSchema)]
pub struct Made {
    /// The template.
    pub template: String,
    /// The day it was made for.
    pub day: String,
    /// The task made.
    pub task: String,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Run {
    pub made: Vec<Made>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    project: String,
}

/// Make every task `project`'s schedules say is due on `today`.
pub fn recur(b: &Board, ctx: &Ctx<'_>, project: &Project, today: Date) -> Result<Run, RpcError> {
    let scheduled: Vec<(String, Value, Date)> = read(b, ctx, project, |s| {
        Ok(templates::live(s)
            .filter_map(|(id, t)| {
                let schedule = Recurrence::from_value(&t.value["schedule"]).ok()?;
                let last = t.value["lastRun"].as_str().and_then(templates::day);
                let at = due(&schedule, last, today)?;
                Some((id.to_owned(), t.value.clone(), at))
            })
            .collect())
    })?;
    let mut run = Run::default();
    for (id, template, at) in scheduled {
        let day = iso(at);
        let cid = format!("tpl-{id}-{day}");
        let used = make(ctx, project, &template, None, None, &day, &cid)?;
        let op = json!({ "op": "patch", "fields": { "lastRun": day } });
        collection::write(b, ctx, project, "template", &id, op)?;
        run.made.push(Made {
            template: id,
            day,
            task: used.task,
        });
    }
    Ok(run)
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
    let today = templates::today(kernel::now_ms());
    for project in projects.iter().filter(|p| timed::here(&ctx, board, p)) {
        match recur(board, &ctx, project, today) {
            Ok(run) if run.made.is_empty() => {}
            Ok(run) => crate::server::log(&format!(
                "templates {}: made {}",
                project.id,
                run.made
                    .iter()
                    .map(|m| m.task.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            Err(e) => crate::server::log(&format!("templates {}: {}", project.id, e.message)),
        }
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "template.run",
            "Make now the recurring tasks that are due, as the daily timer does. A schedule \
             makes one task per day it falls on, however often this runs.",
            move |ctx, p: RunParams| {
                let project = Board::project(ctx, &p.project)?;
                recur(&b, ctx, &project, templates::today(kernel::now_ms()))
            },
        )
        .cli_fills(&["project"]),
    );
}
