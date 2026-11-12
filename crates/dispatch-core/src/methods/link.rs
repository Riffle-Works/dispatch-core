//! Linking projects across your machines.
//!
//! The home side: `link.hello` brings a linked core up to the home's log (as
//! entries, or a snapshot when too far behind) and `link.submit` sequences a
//! linked core's change. The linking side: `project.link` registers a
//! project whose home is another machine.

use std::sync::Arc;

use home::{Command, HomeAt};
use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::{ErrorKind, RpcError};
use link::{CatchUp, MAX_CATCH_UP, catch_up};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::machine::machine_id;
use super::project::{self, Home, Project};
use super::task::board::Board;
use crate::links::Links;
use crate::links::worker::{BoardReset, LinkRefused};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HelloParams {
    /// The project, by its id here.
    project: String,
    /// The last log entry the caller holds.
    after: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Hello {
    /// The entries after `after`, when the caller is close enough.
    entries: Vec<Value>,
    /// The whole board, when the caller is too far behind.
    snapshot: Option<Value>,
    /// The last entry in the home's log.
    last: u64,
    /// Whether more entries follow those sent.
    more: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SubmitParams {
    project: String,
    /// The change's id, made where it was made; sent twice, applied once.
    cid: String,
    actor: String,
    /// A board command, as `home` defines it.
    command: Value,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Submitted {
    /// The rules' answer, as `home` defines it.
    ack: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LinkParams {
    /// The machine the project's home is on.
    machine: String,
    /// The project there: its id or name.
    project: String,
    /// The folder here that holds your copy of its code.
    path: String,
    /// A name here. Defaults to its name there.
    name: Option<String>,
    /// For a sealed project: the team it belongs to. `project` is then the
    /// sealed project's id at the team's home.
    team: Option<String>,
}

/// A project whose home is this core, or a refusal naming where it is.
fn home_here(ctx: &Ctx<'_>, key: &str) -> Result<Project, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, key))?;
    if let Some(home) = &project.home {
        return Err(RpcError::conflict(format!(
            "project `{}` is not at home here; its home is on `{}`",
            project.name, home.machine
        )));
    }
    Ok(project)
}

fn json<T: Serialize>(value: &T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::internal(e.to_string()))
}

fn hello(board: &Board, ctx: &Ctx<'_>, p: &HelloParams) -> Result<Hello, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    let me = ctx.kernel.read(machine_id)?;
    board.homes.with(&project.id, |log| {
        // A home serves its log; so does a former home, until every copy
        // has followed the move it sequenced.
        let moved_away = log.state().home.as_ref().is_some_and(|h| h.machine != me);
        if project.home.is_some() && !moved_away {
            return Err(RpcError::conflict(format!(
                "project `{}` is not at home here",
                project.name
            )));
        }
        let last = log.last();
        match catch_up(p.after, log.oldest()?, last) {
            CatchUp::Snapshot => Ok(Hello {
                entries: vec![],
                snapshot: Some(json(&log.snapshot()?)?),
                last,
                more: false,
            }),
            CatchUp::Entries => {
                let limit = u32::try_from(MAX_CATCH_UP).unwrap_or(u32::MAX);
                let entries = log.entries_after(p.after, limit)?;
                let more = entries.last().is_some_and(|e| e.n < last);
                let entries = entries.iter().map(json).collect::<Result<_, _>>()?;
                Ok(Hello {
                    entries,
                    snapshot: None,
                    last,
                    more,
                })
            }
        }
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HandoverParams {
    /// The project, by its id here.
    project: String,
    /// The machine id of the core taking it over.
    to: String,
    /// The project's id on that core.
    project_there: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HandedOver {
    /// What this core now calls the new home.
    machine: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HomeParams {
    project: String,
    /// Make this machine the project's home.
    #[serde(default)]
    here: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HomeShown {
    project: String,
    /// The machine the home is on, or absent when it is this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
}

/// On the current home: sequence the move, then link this project to the
/// new home. The new home learns of it by pulling the move from here.
fn handover(
    board: &Board,
    links: &Links,
    ctx: &Ctx<'_>,
    p: &HandoverParams,
) -> Result<HandedOver, RpcError> {
    let project = home_here(ctx, &p.project)?;
    let name = links.machine_with_id(&p.to).ok_or_else(|| {
        RpcError::conflict(format!("this machine cannot reach `{}`", p.to))
            .hint("On the home, `machine add` the machine taking over first.")
    })?;
    let home = HomeAt {
        machine: p.to.clone(),
        project: p.project_there.clone(),
    };
    let cid = format!("move:{}:{}", p.to, kernel::now_ms());
    board.submit_as(
        ctx,
        &project,
        &cid,
        "system:link",
        &Command::MoveHome { home },
    )?;
    ctx.kernel.write(|w| {
        w.conn().execute(
            "UPDATE projects SET home_machine = ?1, home_project = ?2 WHERE id = ?3",
            (&name, &p.project_there, &project.id),
        )?;
        Ok(())
    })?;
    links.poke(&name);
    Ok(HandedOver { machine: name })
}

/// Show where a project's home is, or (with `here`) move it to this
/// machine and wait until this machine has taken over.
fn home(links: &Links, ctx: &Ctx<'_>, p: &HomeParams) -> Result<HomeShown, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    let Some(current) = project.home.clone().filter(|_| p.here) else {
        return Ok(HomeShown {
            project: project.name,
            machine: project.home.map(|h| h.machine),
        });
    };
    if !ctx
        .kernel
        .read(|conn| crate::links::outbox::queued(conn, &project.id))?
        .is_empty()
    {
        return Err(
            RpcError::conflict("changes made here are still on their way to the home")
                .hint("Wait until `task list` shows nothing pending, then try again."),
        );
    }
    let me = ctx.kernel.read(machine_id)?;
    let params =
        serde_json::json!({ "project": current.project, "to": me, "projectThere": project.id });
    links.call(&current.machine, "link.handover", params)?;
    links.poke(&current.machine);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    crate::links::blocking(|| {
        loop {
            let now = ctx
                .kernel
                .read(|conn| project::resolve(conn, &project.id))?;
            if now.home.is_none() {
                return Ok(HomeShown {
                    project: now.name,
                    machine: None,
                });
            }
            if std::time::Instant::now() > deadline {
                return Err(RpcError::new(
                    ErrorKind::Unavailable,
                    "the old home agreed, but its log has not arrived yet",
                )
                .hint("It will finish by itself; check `project home` again."));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    })
}

/// Link a sealed project at a team's home. This device must be in the team;
/// the worker opens the project's snapshot and changes with the team's keys.
fn link_sealed(
    ctx: &Ctx<'_>,
    links: &Links,
    p: &LinkParams,
    team: &str,
) -> Result<Project, RpcError> {
    let member: Option<String> = ctx.kernel.read(|conn| {
        Ok(rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT machine FROM teams WHERE id = ?1",
            [team],
            |r| r.get(0),
        ))?)
    })?;
    if member.as_deref() != Some(p.machine.as_str()) {
        return Err(RpcError::conflict(format!(
            "this device is not in team `{team}` at `{}`",
            p.machine
        )));
    }
    let path = project::canonical_dir(&p.path)?;
    let name = match &p.name {
        Some(name) => project::check_name(name)?,
        None => p.project.clone(),
    };
    let home = Home {
        machine: p.machine.clone(),
        project: p.project.clone(),
    };
    let added = ctx.kernel.write(|w| {
        let added = project::insert(w, &path, &name, Some(home))?;
        w.conn().execute(
            "UPDATE projects SET team = ?1 WHERE id = ?2",
            (team, &added.id),
        )?;
        Ok(added)
    })?;
    links.poke(&p.machine);
    Ok(added)
}

pub fn register(table: &mut MethodTable, board: &Board, links: &Arc<Links>) {
    table.add_event(event::<BoardReset>(
        "board.reset",
        "A linked project's board moved in a way only a fresh snapshot shows.",
        "Drop every task and claim of `project`, then subscribe again for a fresh snapshot.",
    ));
    table.add_event(event::<LinkRefused>(
        "link.refused",
        "A change made here while away from a project's home was refused when it arrived.",
        "Nothing to apply; tell the person. A board.reset follows.",
    ));
    let b = board.clone();
    table.add(method(
        "link.hello",
        "For a linked core: the entries of a project's log after `after`, or a snapshot.",
        move |ctx, p: HelloParams| hello(&b, ctx, &p),
    ));
    let b = board.clone();
    table.add(method(
        "link.submit",
        "For a linked core: sequence one of its changes to a project here.",
        move |ctx, p: SubmitParams| {
            let project = home_here(ctx, &p.project)?;
            let command: Command = serde_json::from_value(p.command)
                .map_err(|e| RpcError::invalid_params(format!("command: {e}")))?;
            let ack = b.submit_as(ctx, &project, &p.cid, &p.actor, &command)?;
            Ok(Submitted { ack: json(&ack)? })
        },
    ));
    let (b, l) = (board.clone(), links.clone());
    table.add(method(
        "link.handover",
        "For a core taking a project over: move the project's home there.",
        move |ctx, p: HandoverParams| handover(&b, &l, ctx, &p),
    ));
    let l = links.clone();
    table.add(
        method(
            "project.home",
            "Show which machine a project's home is on, or move it here with --here.\n\nThe \
             move is a command in the project's line, so every copy learns it in order.",
            move |ctx, p: HomeParams| home(&l, ctx, &p),
        )
        .positional(&["project"])
        .cli_fills(&["project"])
        .render(|v| match v["machine"].as_str() {
            Some(machine) => format!(
                "{}'s home is on {machine}.",
                v["project"].as_str().unwrap_or("")
            ),
            None => format!("{}'s home is here.", v["project"].as_str().unwrap_or("")),
        }),
    );
    register_project_link(table, links);
}

/// `project.link`, for both kinds of home.
fn register_project_link(table: &mut MethodTable, links: &Arc<Links>) {
    let l = links.clone();
    table.add(
        method(
            "project.link",
            "Add a project whose home is on another of your machines.\n\nThis machine keeps a \
             full copy of its board and queues changes made here while the home is out of reach.",
            move |ctx, p: LinkParams| {
                if let Some(team) = &p.team {
                    return link_sealed(ctx, &l, &p, team);
                }
                let remote = l.call(&p.machine, "project.list", serde_json::json!({}))?;
                let found = remote["projects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|r| r["id"] == p.project.as_str() || r["name"] == p.project.as_str());
                let found = found.ok_or_else(|| {
                    RpcError::not_found(format!("`{}` has no project `{}`", p.machine, p.project))
                })?;
                if found.get("home").is_some_and(|h| !h.is_null()) {
                    return Err(RpcError::conflict(format!(
                        "`{}` is itself linked there; link to its home instead",
                        p.project
                    )));
                }
                let path = project::canonical_dir(&p.path)?;
                let name = match p.name {
                    Some(name) => project::check_name(&name)?,
                    None => found["name"].as_str().unwrap_or("linked").to_owned(),
                };
                let home = Home {
                    machine: p.machine.clone(),
                    project: found["id"].as_str().unwrap_or_default().to_owned(),
                };
                let added = ctx
                    .kernel
                    .write(|w| project::insert(w, &path, &name, Some(home)))?;
                l.poke(&p.machine);
                Ok(added)
            },
        )
        .paths(&["path"])
        .render(|v| {
            format!(
                "Linked {} to its home on {}.",
                v["name"].as_str().unwrap_or(""),
                v["home"]["machine"].as_str().unwrap_or("")
            )
        }),
    );
}
