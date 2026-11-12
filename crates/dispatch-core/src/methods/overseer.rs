//! What an Overseer reads and is allowed to do (phase 12).
//!
//! The Overseer is an agent like any other; these are its tools. Reading
//! covers everything this core can see: who is stuck, what collides, and
//! what needs this person. Naming the lead and acting as the lead go
//! through the project's line, where `home::lead` decides them. Grants let
//! a person allow a kind of action for a while; anything outside a grant
//! asks first.

use std::collections::BTreeMap;

use home::Command;
use home::lead::Lead;
use home::paths::overlapping;
use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::machine::machine_id;
use super::project;
use super::task::board::{Board, applied, cid_or_new};

const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "overseer/0001-grants",
        sql: "CREATE TABLE overseer_grants (kind TEXT PRIMARY KEY, until_ms INTEGER NOT NULL, by TEXT NOT NULL);",
    },
    Migration {
        id: "overseer/0002-willing",
        sql: "CREATE TABLE overseer_willing (only INTEGER PRIMARY KEY CHECK (only = 1), willing INTEGER NOT NULL);",
    },
];

/// The kinds of action an Overseer may take, each asking first unless granted.
pub const ACTIONS: &[&str] = &["requeue", "reassign", "split", "start-run"];

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeadEvent {
    pub project: String,
    pub lead: Option<Lead>,
    pub rev: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LeadParams {
    project: String,
    /// The core to lead, by machine id; this core when left out. Empty to
    /// name none.
    core: Option<String>,
    /// The core leading now, which this replaces (none when none leads).
    previous: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Item {
    project: String,
    task: String,
    title: String,
    /// Why it is listed.
    why: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Items {
    items: Vec<Item>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Attention {
    /// Open gates: questions blocking someone until a person answers.
    gates: Vec<Value>,
    /// Tasks waiting in review.
    reviews: Vec<Item>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GrantParams {
    /// One of: requeue, reassign, split, start-run.
    kind: String,
    /// For how long, in minutes.
    minutes: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WillingParams {
    /// Whether this core's Overseer is on and may be named lead.
    willing: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Willing {
    willing: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct KindParams {
    kind: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Grants {
    /// Each granted kind and until when, in milliseconds since the epoch.
    grants: BTreeMap<String, i64>,
}

fn text(task: &home::Task, field: &str) -> String {
    task.value(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Session ids by observed or reported state, from the session registry.
fn session_states(ctx: &Ctx<'_>) -> BTreeMap<String, String> {
    let Ok(list) = ctx
        .kernel
        .call(ctx.caller, "session.list", json!({ "all": true }))
    else {
        return BTreeMap::new();
    };
    list["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some((
                s["id"].as_str()?.to_owned(),
                s["state"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect()
}

/// Claimed tasks whose holder is stalled, ended or unknown, and blocked
/// sessions' tasks.
fn stuck(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
    let states = session_states(ctx);
    let mut items = Vec::new();
    for p in ctx.kernel.read(project::all)? {
        ctx.kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                for (task_id, claim) in &state.claims {
                    let why = match states.get(&claim.holder).map(String::as_str) {
                        Some("stalled") => "its holder stalled",
                        Some("ended") => "its holder ended",
                        Some("blocked") => "its holder is blocked on a person",
                        Some(_) => continue,
                        None => "its holder is no session this core knows",
                    };
                    let Some(task) = state.live(task_id) else {
                        continue;
                    };
                    items.push(Item {
                        project: p.id.clone(),
                        task: task_id.clone(),
                        title: text(task, "title"),
                        why: why.into(),
                    });
                }
                Ok(())
            })
        })?;
    }
    Ok(Items { items })
}

/// Claims in one project whose declared paths overlap another open task's.
fn collisions(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
    let mut items = Vec::new();
    for p in ctx.kernel.read(project::all)? {
        ctx.kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                for (claimed, claim) in &state.claims {
                    for (id, task) in state
                        .tasks
                        .iter()
                        .filter(|(id, t)| !t.removed && *id != claimed)
                    {
                        let writes: Vec<String> = task
                            .value("writes")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|w| w.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let paths = overlapping(&claim.writes, &writes);
                        if !paths.is_empty() && text(task, "status") != "landed" {
                            items.push(Item {
                                project: p.id.clone(),
                                task: id.clone(),
                                title: text(task, "title"),
                                why: format!(
                                    "declares {} that {claimed} (held by {}) writes",
                                    paths.join(", "),
                                    claim.holder
                                ),
                            });
                        }
                    }
                }
                Ok(())
            })
        })?;
    }
    Ok(Items { items })
}

/// What needs this person: open gates and tasks in review.
fn attention(board: &Board, ctx: &Ctx<'_>) -> Result<Attention, RpcError> {
    let gates = ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, sender, body, created_at_ms FROM messages
             WHERE kind = 'question' AND blocking = 1 AND choice IS NULL ORDER BY n",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(
                json!({ "id": r.get::<_, String>(0)?, "from": r.get::<_, String>(1)?,
                       "body": r.get::<_, String>(2)?, "atMs": r.get::<_, i64>(3)? }),
            )
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })?;
    let mut reviews = Vec::new();
    for p in ctx.kernel.read(project::all)? {
        let model = crate::homes::status_model(std::path::Path::new(&p.path))?;
        ctx.kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                for (id, task) in state.tasks.iter().filter(|(_, t)| !t.removed) {
                    if text(task, "status") == model.roles.review {
                        reviews.push(Item {
                            project: p.id.clone(),
                            task: id.clone(),
                            title: text(task, "title"),
                            why: "in review".into(),
                        });
                    }
                }
                Ok(())
            })
        })?;
    }
    Ok(Attention { gates, reviews })
}

/// Whether this core's Overseer is on and willing to lead; it is until
/// its person says otherwise.
fn willing(conn: &rusqlite::Connection) -> Result<bool, RpcError> {
    let row: Option<bool> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT willing FROM overseer_willing WHERE only = 1",
        [],
        |r| r.get(0),
    ))?;
    Ok(row.unwrap_or(true))
}

fn set_willing(ctx: &Ctx<'_>, p: &WillingParams) -> Result<Willing, RpcError> {
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_willing (only, willing) VALUES (1, ?1)",
            [p.willing],
        )?;
        Ok(())
    })?;
    Ok(Willing { willing: p.willing })
}

fn name_lead(board: &Board, ctx: &Ctx<'_>, p: LeadParams) -> Result<Value, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let me = ctx.kernel.read(machine_id)?;
    let core = match p.core {
        Some(c) if c.is_empty() => None,
        Some(c) => Some(c),
        None => Some(me.clone()),
    };
    if core.as_deref() == Some(me.as_str()) && !ctx.kernel.read(willing)? {
        return Err(RpcError::conflict(
            "this core's Overseer is off or unwilling to lead; `overseer.willing` turns it on",
        ));
    }
    let command = Command::Lead {
        core: core.clone(),
        previous: p.previous,
    };
    applied(board.submit(ctx, &project, &cid_or_new(None), &command)?)?;
    Ok(json!({ "project": project.id, "lead": core }))
}

fn grant(ctx: &Ctx<'_>, p: &GrantParams) -> Result<Grants, RpcError> {
    if !ACTIONS.contains(&p.kind.as_str()) {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not an action; use one of: {}",
            p.kind,
            ACTIONS.join(", ")
        )));
    }
    let until = kernel::now_ms() + i64::from(p.minutes) * 60_000;
    let by = super::caller::principal(ctx);
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_grants (kind, until_ms, by) VALUES (?1, ?2, ?3)",
            (&p.kind, until, by),
        )?;
        Ok(())
    })?;
    grants(ctx)
}

fn grants(ctx: &Ctx<'_>) -> Result<Grants, RpcError> {
    let now = kernel::now_ms();
    ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT kind, until_ms FROM overseer_grants WHERE until_ms > ?1")?;
        let rows = stmt.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(Grants {
            grants: rows.collect::<Result<_, _>>()?,
        })
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<LeadEvent>(
        "lead.changed",
        "A project's lead core changed.",
        "Nothing to apply to tasks; `lead.core`'s Overseer now acts for everyone.",
    ));
    let b = board.clone();
    table.add(method(
        "overseer.lead",
        "Name the core whose Overseer acts for everyone on a project.\n\nFor one person's \
         machines the project's home names it; for a team, the server does. Pass the lead \
         now as `previous`, so two namings racing cannot both win.",
        move |ctx, p: LeadParams| name_lead(&b, ctx, p),
    ));
    let b = board.clone();
    table.add(method(
        "overseer.stuck",
        "Claimed work whose holder stalled, ended or is blocked.",
        move |ctx, _: NoParams| stuck(&b, ctx),
    ));
    let b = board.clone();
    table.add(method(
        "overseer.collisions",
        "Open tasks that declare paths a claim already writes.",
        move |ctx, _: NoParams| collisions(&b, ctx),
    ));
    let b = board.clone();
    table.add(method(
        "overseer.attention",
        "What needs a person: open gates and tasks in review.",
        move |ctx, _: NoParams| attention(&b, ctx),
    ));
    table.add(method(
        "overseer.grant",
        "Let the Overseer take one kind of action without asking, for a while.",
        |ctx, p: GrantParams| grant(ctx, &p),
    ));
    table.add(method(
        "overseer.revoke",
        "Withdraw a grant: that action asks again.",
        |ctx, p: KindParams| {
            ctx.kernel.write(|w| {
                w.conn()
                    .execute("DELETE FROM overseer_grants WHERE kind = ?1", [&p.kind])?;
                Ok(())
            })?;
            grants(ctx)
        },
    ));
    table.add(method(
        "overseer.willing",
        "Say whether this core's Overseer is on and may lead. A core that is not \
         willing is never named.",
        |ctx, p: WillingParams| set_willing(ctx, &p),
    ));
    table.add(method(
        "overseer.status",
        "Whether this core's Overseer is on and willing to lead.",
        |ctx, _: NoParams| {
            Ok(Willing {
                willing: ctx.kernel.read(willing)?,
            })
        },
    ));
    table.add(method(
        "overseer.grants",
        "The grants in force.",
        |ctx, _: NoParams| grants(ctx),
    ));
}
