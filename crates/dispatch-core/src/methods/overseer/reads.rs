//! The Overseer's reads: who is stuck, what collides, and what needs a
//! person, across every project this core can see.

use std::collections::BTreeMap;

use home::paths::overlapping;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::{Attention, Item, Items};
use crate::methods::task::board::Board;
use crate::methods::{project, repo};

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

/// One project's side of a collision check: its claims and open tasks,
/// with their declared paths made relative to the repo it shares.
struct Side {
    project: String,
    name: String,
    repo: Option<String>,
    claims: Vec<(String, String, Vec<String>)>,
    open: Vec<(String, String, Vec<String>)>,
}

fn declared(task: &home::Task) -> Vec<String> {
    task.value("writes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|w| w.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Claims whose declared paths overlap another open task's: in the same
/// project, or in another project inside the same repo (a monorepo's
/// `apps/web` and `packages/core`), compared as paths in that repo.
pub(super) fn collisions(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
    let mut sides = Vec::new();
    for p in ctx.kernel.read(project::all)? {
        let sub = p.subdir.clone();
        let in_repo = |w: Vec<String>| -> Vec<String> {
            w.iter().map(|w| repo::in_repo(sub.as_deref(), w)).collect()
        };
        let mut side = Side {
            project: p.id.clone(),
            name: p.name.clone(),
            repo: p.repo.clone(),
            claims: Vec::new(),
            open: Vec::new(),
        };
        ctx.kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                for (id, claim) in &state.claims {
                    side.claims.push((
                        id.clone(),
                        claim.holder.clone(),
                        in_repo(claim.writes.clone()),
                    ));
                }
                for (id, task) in state.tasks.iter().filter(|(_, t)| !t.removed) {
                    if text(task, "status") != "landed" {
                        side.open
                            .push((id.clone(), text(task, "title"), in_repo(declared(task))));
                    }
                }
                Ok(())
            })
        })?;
        sides.push(side);
    }
    Ok(Items {
        items: collide(&sides),
    })
}

fn collide(sides: &[Side]) -> Vec<Item> {
    let mut items = Vec::new();
    for a in sides {
        for b in sides {
            let same = a.project == b.project;
            if !same && (a.repo.is_none() || a.repo != b.repo) {
                continue;
            }
            for (claimed, holder, writes) in &a.claims {
                for (id, title, theirs) in &b.open {
                    if same && id == claimed {
                        continue;
                    }
                    let paths = overlapping(theirs, writes);
                    if paths.is_empty() {
                        continue;
                    }
                    let whose = if same {
                        String::new()
                    } else {
                        format!(" in {}", a.name)
                    };
                    items.push(Item {
                        project: b.project.clone(),
                        task: id.clone(),
                        title: title.clone(),
                        why: format!(
                            "declares {} that {claimed}{whose} (held by {holder}) writes",
                            paths.join(", ")
                        ),
                    });
                }
            }
        }
    }
    items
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
    let mut items = ctx.kernel.read(|c| super::flag_api::named(c, &names))?;
    // A project's Overseer sees what waits in its own project; Main and the
    // person see everything.
    let scope = ctx
        .caller
        .session_row()
        .and_then(|n| {
            ctx.kernel
                .read(|c| super::role::conversation_of_row(c, n))
                .ok()
                .flatten()
        })
        .and_then(|c| c.project);
    if let Some(project) = scope {
        items.retain(|i| i.project.as_deref().is_none_or(|p| p == project));
        reviews.retain(|i| i.project == project);
    }
    Ok(Attention {
        gates,
        reviews,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(
        project: &str,
        repo: Option<&str>,
        claims: &[(&str, &[&str])],
        open: &[(&str, &[&str])],
    ) -> Side {
        let v = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        Side {
            project: project.into(),
            name: project.into(),
            repo: repo.map(str::to_owned),
            claims: claims
                .iter()
                .map(|(t, w)| ((*t).into(), "r-1".into(), v(w)))
                .collect(),
            open: open
                .iter()
                .map(|(t, w)| ((*t).into(), "T".into(), v(w)))
                .collect(),
        }
    }

    #[test]
    fn projects_in_one_repo_collide_but_separate_repos_never_do() {
        let web = side("web", Some("/m"), &[("t-1", &["apps/web/src/a.ts"])], &[]);
        let core = side("core", Some("/m"), &[], &[("t-2", &["apps/web/src/**"])]);
        let other = side("other", Some("/o"), &[], &[("t-3", &["apps/web/src/a.ts"])]);
        let items = collide(&[web, core, other]);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].task, "t-2");
        assert!(items[0].why.contains("t-1 in web"), "{}", items[0].why);
        let alone = side(
            "x",
            None,
            &[("t-1", &["a"])],
            &[("t-1", &["a"]), ("t-2", &["a"])],
        );
        let items = collide(&[alone]);
        assert_eq!(
            items.iter().map(|i| i.task.as_str()).collect::<Vec<_>>(),
            ["t-2"]
        );
    }
}
