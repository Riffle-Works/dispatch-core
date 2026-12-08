//! Who is on triage duty for a project, what is snoozed, and the queue
//! (K1). Both are this machine's, in its database.

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::decide::{Duty, on_duty};
use crate::homes::status_model;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "triage/0001-duty",
    sql: "CREATE TABLE triage_duty (project TEXT PRIMARY KEY, duty TEXT NOT NULL);
          CREATE TABLE triage_snoozed (
            project TEXT NOT NULL,
            task TEXT NOT NULL,
            until_ms INTEGER NOT NULL,
            PRIMARY KEY (project, task)
          );",
}];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectParams {
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetDutyParams {
    project: String,
    /// Who takes turns, in order: handles or actors. Empty clears it.
    people: Vec<String>,
    /// How long each turn lasts, in days; none for one person always.
    rotation_days: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DutyView {
    project: String,
    #[serde(flatten)]
    duty: Duty,
    /// Who is on duty now.
    #[serde(skip_serializing_if = "Option::is_none")]
    on_duty: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    id: String,
    title: String,
    status: String,
    created: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Queue {
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_duty: Option<String>,
    /// Tasks in triage, oldest first, less those snoozed.
    tasks: Vec<Waiting>,
    /// How many are snoozed.
    snoozed: usize,
}

fn duty_of(conn: &rusqlite::Connection, project: &str) -> Result<Duty, RpcError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT duty FROM triage_duty WHERE project = ?1",
            [project],
            |r| r.get(0),
        )
        .optional()?;
    Ok(text
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// Snooze a task until a time, or clear its snooze.
pub(super) fn snooze(
    ctx: &Ctx<'_>,
    project: &str,
    task: &str,
    until_ms: Option<i64>,
) -> Result<(), RpcError> {
    ctx.kernel.write(|w| {
        match until_ms {
            Some(until) => w.conn().execute(
                "INSERT INTO triage_snoozed (project, task, until_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (project, task) DO UPDATE SET until_ms = ?3",
                (project, task, until),
            )?,
            None => w.conn().execute(
                "DELETE FROM triage_snoozed WHERE project = ?1 AND task = ?2",
                [project, task],
            )?,
        };
        Ok(())
    })
}

fn view(project: String, duty: Duty) -> DutyView {
    DutyView {
        project,
        on_duty: on_duty(&duty, kernel::now_ms()).map(str::to_owned),
        duty,
    }
}

fn set_duty(ctx: &Ctx<'_>, p: SetDutyParams) -> Result<DutyView, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    if p.people.iter().any(|w| w.trim().is_empty()) {
        return Err(RpcError::invalid_params("each person on duty is named"));
    }
    let duty = Duty {
        people: p.people,
        rotation_days: p.rotation_days.filter(|d| *d > 0),
        start_ms: kernel::now_ms(),
    };
    let text = serde_json::to_string(&duty).map_err(|e| RpcError::internal(e.to_string()))?;
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO triage_duty (project, duty) VALUES (?1, ?2)
             ON CONFLICT (project) DO UPDATE SET duty = ?2",
            [&project.id, &text],
        )?;
        Ok(())
    })?;
    Ok(view(project.id, duty))
}

fn queue(board: &Board, ctx: &Ctx<'_>, p: &ProjectParams) -> Result<Queue, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let model = status_model(std::path::Path::new(&project.path))?;
    let now_ms = kernel::now_ms();
    let (duty, snoozed): (Duty, Vec<String>) = ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT task FROM triage_snoozed WHERE project = ?1 AND until_ms > ?2")?;
        let rows = stmt.query_map((&project.id, now_ms), |r| r.get(0))?;
        Ok((duty_of(conn, &project.id)?, rows.collect::<Result<_, _>>()?))
    })?;
    let (mut tasks, held) = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let text = |t: &home::Task, f: &str| {
                t.value(f)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let mut tasks = Vec::new();
            let mut held = 0;
            for (id, t) in state.tasks.iter().filter(|(_, t)| !t.removed) {
                let status = text(t, "status");
                if model.kind_of(&status) != "triage"
                    || t.value("archivedAt").is_some_and(|v| !v.is_null())
                {
                    continue;
                }
                if snoozed.contains(id) {
                    held += 1;
                    continue;
                }
                tasks.push(Waiting {
                    id: id.clone(),
                    title: text(t, "title"),
                    status,
                    created: text(t, "created"),
                });
            }
            Ok((tasks, held))
        })
    })?;
    tasks.sort_by(|a, b| a.created.cmp(&b.created).then_with(|| a.id.cmp(&b.id)));
    Ok(Queue {
        project: project.id,
        on_duty: on_duty(&duty, now_ms).map(str::to_owned),
        tasks,
        snoozed: held,
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    table.add(
        method(
            "triage.setDuty",
            "Set who is on triage duty for a project: one person, or several taking turns.",
            move |ctx, p: SetDutyParams| set_duty(ctx, p),
        )
        .access(Access::Session)
        .positional(&["people"])
        .cli_fills(&["project"]),
    );
    table.add(
        method(
            "triage.duty",
            "Who is on triage duty for a project now, and the rotation.",
            move |ctx, p: ProjectParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let duty = ctx.kernel.read(|conn| duty_of(conn, &project.id))?;
                Ok(view(project.id, duty))
            },
        )
        .access(Access::Session)
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "triage.queue",
            "A project's tasks waiting in triage, oldest first, and who is on duty.",
            move |ctx, p: ProjectParams| queue(&b, ctx, &p),
        )
        .access(Access::Session)
        .cli_fills(&["project"]),
    );
}
