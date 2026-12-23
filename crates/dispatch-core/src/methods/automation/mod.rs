//! Automations: Overseer turns started by a schedule or an event, over the
//! `automation` collection whose rules are `home::automations`.
//!
//! `automation.set` makes or changes one (from a built-in template when
//! named), `automation.run` fires one now (`dryRun` records what it would
//! do and takes nothing), and `automation.history` shows each firing: what
//! it changed, what it asked, and what it cost. The Overseer's worker
//! fires the rest (`watch::tick`).
//!
//! A firing's turn takes without asking only the actions its automation
//! grants, in its own conversation; anything else asks the person through
//! a gate, as any turn of the Overseer's own initiative does. An
//! automation fires only as this machine's person approved it
//! (`approval`): whoever wrote it, only `automation.approve`, given the
//! fingerprint its person was shown, approves it (`set`).

mod approval;
#[cfg(test)]
mod approval_tests;
mod approve;
mod decide;
mod fire;
mod history;
mod outside;
mod prompt;
mod set;
mod store;
mod templates;
#[cfg(test)]
mod tests;
mod tools;
mod types;
mod watch;

use std::sync::Arc;
use std::time::{Duration, Instant};

use home::automations;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::methods::collection;
use crate::methods::overseer::automate;
use crate::methods::overseer::live::Live;
use crate::methods::project::Project;
use crate::methods::task::board::Board;
pub use approval::{Capped, Pending, capped, clear_capped, pending};
pub use approve::answer;
pub use fire::{cap, grants};
use history::Firing;
pub use outside::task_from_outside;
pub use store::{FiringOf, firing_of};
pub use tools::tool_refusal;
use types::{
    Entry, EntryList, FiringList, GetParams, Got, HistoryParams, ListParams, RemoveParams,
    RunParams, SetParams, TemplateList,
};
pub use watch::{begin, tick};

/// The automation `key` (its id or name, ignoring case) in `project`.
fn found(
    b: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    key: &str,
) -> Result<(String, Value), RpcError> {
    ctx.kernel
        .read(|conn| {
            b.read(conn, project, |state, _| {
                let all: Vec<_> = automations::live(state).collect();
                Ok(all
                    .iter()
                    .find(|(id, _)| *id == key)
                    .or_else(|| {
                        all.iter().find(|(_, a)| {
                            a.value["name"]
                                .as_str()
                                .is_some_and(|n| n.eq_ignore_ascii_case(key))
                        })
                    })
                    .map(|(id, a)| ((*id).to_owned(), a.value.clone())))
            })
        })?
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no automation `{key}`")))
}

fn entry(ctx: &Ctx<'_>, project: &Project, id: &str, value: &Value) -> Result<Entry, RpcError> {
    let (dropped, last_dropped, approved) = ctx.kernel.read(|conn| {
        let (n, why) = store::drops(conn, &project.id, id)?;
        Ok((n, why, approval::is_approved(conn, &project.id, id, value)?))
    })?;
    Ok(Entry::of(id, value, dropped, last_dropped, approved))
}

fn list(b: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<EntryList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let all: Vec<(String, Value)> = ctx.kernel.read(|conn| {
        b.read(conn, &project, |state, _| {
            Ok(automations::live(state)
                .map(|(id, a)| (id.to_owned(), a.value.clone()))
                .collect())
        })
    })?;
    let mut automations = all
        .iter()
        .map(|(id, v)| entry(ctx, &project, id, v))
        .collect::<Result<Vec<_>, _>>()?;
    automations.sort_by_key(|a| a.name.to_lowercase());
    Ok(EntryList { automations })
}

fn remove(b: &Board, ctx: &Ctx<'_>, p: &RemoveParams) -> Result<Value, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, _) = found(b, ctx, &project, &p.automation)?;
    collection::write(
        b,
        ctx,
        &project,
        "automation",
        &id,
        json!({ "op": "remove" }),
    )?;
    Ok(json!({ "id": id, "removed": true }))
}

/// What `automation.set` does, as its method says.
const SET_DOC: &str = "Make an automation, or change one named by `id` (its id or name).\n\nA new one \
    needs a name, a trigger and instructions, or a built-in `template` that gives \
    them. Its `grants` are the Overseer actions its turns take without asking; \
    anything else asks you. What it writes is not approved: \
    `automation.approve` approves it, by the fingerprint this answers. Turning \
    one on needs it approved as it stands; with `fingerprint`, nothing is \
    written if it changed since you were shown it.";

/// How long `automation.run` holds by default with `wait`, and at most.
const DEFAULT_WAIT_MS: u64 = 600_000;
const MAX_WAIT_MS: u64 = 3_600_000;

fn run(b: &Board, live: &Live, ctx: &Ctx<'_>, p: &RunParams) -> Result<Firing, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, value) = found(b, ctx, &project, &p.automation)?;
    if !ctx.kernel.read(automate::willing)? {
        return Err(RpcError::conflict(
            "this core's Overseer is off; `overseer.willing` turns it on",
        ));
    }
    let dry = p.dry_run == Some(true);
    let approved = ctx
        .kernel
        .read(|conn| approval::is_approved(conn, &project.id, &id, &value))?;
    set::may_run(
        &id,
        &approval::fingerprint(&value),
        p.fingerprint.as_deref(),
        approved,
    )?;
    let f = fire::Fire {
        project: &project.id,
        id: &id,
        value: &value,
        why: if dry {
            "your person asked for a dry run".into()
        } else {
            "your person ran it by hand".into()
        },
        dry,
        manual: true,
        task: None,
    };
    let row = fire::fire(ctx.kernel, live, &f)?;
    if p.wait.unwrap_or(dry) {
        let most = p.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
        let deadline = Instant::now() + Duration::from_millis(most);
        while Instant::now() < deadline {
            let now = ctx.kernel.read(|conn| store::get(conn, &row.id))?;
            if matches!(now.state.as_str(), "done" | "failed") {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    ctx.kernel.read(|conn| history::firing(conn, &row.id))
}

fn get(b: &Board, ctx: &Ctx<'_>, p: &GetParams) -> Result<Got, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let (id, value) = found(b, ctx, &project, &p.automation)?;
    let firings = ctx
        .kernel
        .read(|conn| history::list(conn, &project.id, Some(&id), 10))?;
    Ok(Got {
        automation: entry(ctx, &project, &id, &value)?,
        history: firings,
    })
}

fn history_of(b: &Board, ctx: &Ctx<'_>, p: &HistoryParams) -> Result<FiringList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let id = match &p.automation {
        Some(key) => Some(found(b, ctx, &project, key)?.0),
        None => None,
    };
    let firings = ctx.kernel.read(|conn| {
        history::list(
            conn,
            &project.id,
            id.as_deref(),
            p.limit.unwrap_or(50).min(500),
        )
    })?;
    Ok(FiringList { firings })
}

pub fn register(table: &mut MethodTable, board: &Board, live: &Arc<Live>) {
    table.add_migrations(store::MIGRATIONS);
    table.add_migrations(approval::MIGRATIONS);
    let b = board.clone();
    table.add(
        method(
            "automation.list",
            "The automations of a project: Overseer turns a schedule or an event starts.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "automation.get",
            "One automation, by id or name, with its latest firings.",
            move |ctx, p: GetParams| get(&b, ctx, &p),
        )
        .positional(&["automation"])
        .cli_fills(&["project"])
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method("automation.set", SET_DOC, move |ctx, p: SetParams| {
            set::set(&b, ctx, p)
        })
        .cli_fills(&["project"])
        .access(Access::Operator),
    );
    let b = board.clone();
    table.add(
        method(
            "automation.approve",
            "Approve an automation as it stands, so its trigger fires it on this machine with \
             its grants. Every automation waits on this, wherever it was written, \
             `automation.set` included. It takes the `fingerprint` you were shown (`automation.get`): if it \
             changed since, nothing is approved.",
            move |ctx, p: types::ApproveParams| approve::approve(&b, ctx, &p),
        )
        .positional(&["automation"])
        .cli_fills(&["project"])
        .access(Access::Operator),
    );
    let b = board.clone();
    table.add(
        method(
            "automation.remove",
            "Remove an automation. Its history stays.",
            move |ctx, p: RemoveParams| remove(&b, ctx, &p),
        )
        .positional(&["automation"])
        .cli_fills(&["project"])
        .access(Access::Operator),
    );
    let (b, l) = (board.clone(), live.clone());
    table.add(
        method(
            "automation.run",
            "Fire an automation now, enabled or not, once this machine approved it as it \
             stands (with `fingerprint`: only the version you were shown). With `dryRun`, \
             its turn's actions are recorded as planned and none is taken; the call then \
             holds until the turn is over (`wait`) and answers with what it planned.",
            move |ctx, p: RunParams| run(&b, &l, ctx, &p),
        )
        .positional(&["automation"])
        .cli_fills(&["project"])
        .access(Access::Operator),
    );
    let b = board.clone();
    table.add(
        method(
            "automation.history",
            "Each firing, newest first: why it fired, what it changed, what it asked you, what \
             it planned in a dry run, and what it cost.",
            move |ctx, p: HistoryParams| history_of(&b, ctx, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Overseer),
    );
    table.add(
        method(
            "automation.templates",
            "The built-in automations (Autopilot) that `automation.set` takes as `template`.",
            |_, _: types::NoParams| {
                Ok(TemplateList {
                    templates: templates::all(),
                })
            },
        )
        .access(Access::Overseer),
    );
}
