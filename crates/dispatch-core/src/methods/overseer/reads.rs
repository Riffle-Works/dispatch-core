//! The Overseer's reads: who is stuck, what collides, and what needs a
//! person, across every project this core can see.

use std::collections::BTreeMap;

use home::paths::overlapping;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::{Attention, Item, Items};
use crate::methods::project;
use crate::methods::task::board::Board;

pub(super) fn text(task: &home::Task, field: &str) -> String {
    task.value(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Session ids by observed or reported state, from the session registry.
pub(super) fn session_states(ctx: &Ctx<'_>) -> BTreeMap<String, String> {
    let Ok(list) = ctx
        .kernel
        .call(ctx.caller, "session.list", json!({ "ended": true }))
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
pub(super) fn stuck(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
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
pub(super) fn collisions(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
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
pub(super) fn attention(board: &Board, ctx: &Ctx<'_>) -> Result<Attention, RpcError> {
    let gates = ctx
        .kernel
        .read(messages::store::open_questions)?
        .into_iter()
        .map(|m| json!({ "id": m.id, "from": m.from, "body": m.body, "atMs": m.created_at_ms }))
        .collect();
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
    let names = super::names::Index::load(ctx.kernel, board);
    let items = ctx.kernel.read(|c| super::flag_api::named(c, &names))?;
    Ok(Attention {
        gates,
        reviews,
        items,
    })
}
