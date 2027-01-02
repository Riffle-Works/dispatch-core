//! The Overseer's reads: who is stuck, what collides, and what needs a
//! person, across every project this core can see.

use std::collections::BTreeMap;

use home::paths::overlapping;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use runner::model::{Run, RunState};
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

/// A task's key in its project, such as `APP-4`, when it has one.
fn key_of(p: &project::Project, task: &home::Task) -> Option<String> {
    let k = crate::methods::task::keys::project_key(p).ok()?;
    home::model::keys::number_of(task).map(|n| home::model::keys::format_key(&k, n))
}

/// A task as a person names it: its key and title.
fn label(key: Option<&str>, title: &str) -> String {
    match key {
        Some(k) if title.is_empty() => k.to_owned(),
        Some(k) => format!("{k} {title}"),
        None => title.to_owned(),
    }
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

/// Why work is stuck when whoever holds it went quiet.
pub(super) const STALLED: &str = "its holder stalled";

/// Why work held by a session in `state` is stuck, or none when it goes on.
fn halted(state: &str) -> Option<&'static str> {
    match state {
        "stalled" => Some(STALLED),
        "ended" => Some("its holder ended"),
        "blocked" => Some("its holder is blocked on a person"),
        _ => None,
    }
}

/// Why a run's task is stuck, or none while the run goes on: an agent at
/// work, checks, a review, or a pull request or merge that waits its turn.
fn run_halted(run: &Run, states: &BTreeMap<String, String>) -> Option<&'static str> {
    if run.state.is_over() {
        return Some("its run is over");
    }
    if run.state == RunState::Waiting {
        return halted("blocked");
    }
    // Between phases no agent works, and the last one's session has ended.
    run.phase?;
    let state = states.get(run.session.as_ref()?)?;
    // An agent that just ended is the runner's to pick up.
    halted(state).filter(|_| state != "ended")
}

/// Claimed tasks whose holder is stalled, ended or unknown, and blocked
/// sessions' tasks. A run holds its task under its own id, so it is judged
/// by where it stands.
pub(super) fn stuck(board: &Board, ctx: &Ctx<'_>) -> Result<Items, RpcError> {
    let states = session_states(ctx);
    let runs: BTreeMap<String, Run> = ctx
        .kernel
        .read(runner::store::list)?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    let mut items = Vec::new();
    for p in ctx.kernel.read(project::all)? {
        ctx.kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                for (task_id, claim) in &state.claims {
                    let holder = &claim.holder;
                    let why = match (states.get(holder), runs.get(holder)) {
                        (Some(s), _) => halted(s),
                        (None, Some(run)) => run_halted(run, &states),
                        // A teammate's run or session: their core knows how
                        // it is, and this one does not.
                        (None, None) if p.home.is_some() => None,
                        (None, None) => Some("its holder is no session this core knows"),
                    };
                    let Some(why) = why else { continue };
                    let Some(task) = state.live(task_id) else {
                        continue;
                    };
                    items.push(Item {
                        project: p.id.clone(),
                        project_name: p.name.clone(),
                        task: task_id.clone(),
                        key: key_of(&p, task),
                        title: text(task, "title"),
                        why: why.into(),
                        claimed_by: None,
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
    /// Each claimed task's id, its key and title, and the paths it writes.
    claims: Vec<(String, String, Vec<String>)>,
    /// Each open task's id, key, title and declared paths.
    open: Vec<(String, Option<String>, String, Vec<String>)>,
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
                    let named = state.live(id).map_or_else(
                        || id.clone(),
                        |t| label(key_of(&p, t).as_deref(), &text(t, "title")),
                    );
                    side.claims
                        .push((id.clone(), named, in_repo(claim.writes.clone())));
                }
                for (id, task) in state.tasks.iter().filter(|(_, t)| !t.removed) {
                    if text(task, "status") != "landed" {
                        side.open.push((
                            id.clone(),
                            key_of(&p, task),
                            text(task, "title"),
                            in_repo(declared(task)),
                        ));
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
            for (claimed_id, claimed, writes) in &a.claims {
                for (id, key, title, theirs) in &b.open {
                    if same && id == claimed_id {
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
                        project_name: b.name.clone(),
                        task: id.clone(),
                        key: key.clone(),
                        title: title.clone(),
                        why: format!(
                            "declares {}, which {claimed}{whose} writes under its claim",
                            paths.join(", ")
                        ),
                        claimed_by: Some(claimed_id.clone()),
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
        .read(messages::store::open_questions_for_people)?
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
                            project_name: p.name.clone(),
                            task: id.clone(),
                            key: key_of(&p, task),
                            title: text(task, "title"),
                            why: "in review".into(),
                            claimed_by: None,
                        });
                    }
                }
                Ok(())
            })
        })?;
    }
    let names = super::names::Index::load(ctx.kernel, board);
    let mut items = ctx.kernel.read(|c| super::flag_api::named(c, &names))?;
    super::route::fill(ctx.kernel, &mut items)?;
    // A teammate's words wait on the person: no agent reads them here, the
    // Overseer included.
    if ctx.caller.session_row().is_some() {
        for item in &mut items {
            item.connection = None;
        }
    }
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
    super::outcome::fill(ctx.kernel, &mut items);
    let summary = super::summary::attention(&reviews, &items);
    Ok(Attention {
        gates,
        reviews,
        items,
        summary,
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
        let key = |t: &str| t.replace("t-", "APP-");
        Side {
            project: project.into(),
            name: project.into(),
            repo: repo.map(str::to_owned),
            claims: claims
                .iter()
                .map(|(t, w)| ((*t).into(), label(Some(&key(t)), "T"), v(w)))
                .collect(),
            open: open
                .iter()
                .map(|(t, w)| ((*t).into(), Some(key(t)), "T".into(), v(w)))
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
        assert!(items[0].why.contains("APP-1 T in web"), "{}", items[0].why);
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
