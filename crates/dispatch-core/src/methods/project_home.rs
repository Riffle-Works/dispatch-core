//! A project's one home, and moving it between your machines.
//!
//! `project.home` shows it, or takes it over for this machine; the old home
//! answers `link.handover`. The move is a command in the project's own line,
//! so every copy learns it in order. Sending a project to a machine that
//! cannot reach this one is `project_move`.

use std::sync::Arc;

use home::{Command, HomeAt};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::link::home_here;
use super::machine::machine_id;
use super::project::{self, Project};
use super::task::board::Board;
use crate::links::Links;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HandoverParams {
    /// The project, by its id here.
    project: String,
    /// The machine id of the core taking it over.
    to: String,
    /// The project's id on that core.
    project_there: String,
    /// The core taking over comes here but cannot be reached from here (a
    /// Mac and its server): hand over all the same. This core serves its log
    /// until the other has it, and is then told to forget the project.
    #[serde(default)]
    leave: bool,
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

/// Refuse while runs on `project` may still do something here: once it has
/// left, nothing here could carry their work to its board.
fn nothing_running(ctx: &Ctx<'_>, project: &Project) -> Result<(), RpcError> {
    let going = ctx
        .kernel
        .read(runner::store::unfinished)?
        .into_iter()
        .filter(|r| r.project == project.id)
        .count();
    if going == 0 {
        return Ok(());
    }
    let runs = if going == 1 { "run is" } else { "runs are" };
    Err(RpcError::conflict(format!(
        "{going} {runs} still open on `{}` there",
        project.name
    ))
    .hint("Merge, stop or dismiss them first; their work is on that machine."))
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
    let name = match links.machine_with_id(&p.to) {
        Some(name) => name,
        None if p.leave => {
            nothing_running(ctx, &project)?;
            p.to.clone()
        }
        None => {
            return Err(
                RpcError::conflict(format!("this machine cannot reach `{}`", p.to))
                    .hint("On the home, `machine add` the machine taking over first."),
            );
        }
    };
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

/// Ask the home to hand the project over to this machine. Whether it cannot
/// reach this one, so the copy left there would hear no more.
fn hand_over(
    links: &Links,
    ctx: &Ctx<'_>,
    current: &project::Home,
    me: &str,
    here: &str,
) -> Result<bool, RpcError> {
    let mut params = json!({ "project": current.project, "to": me, "projectThere": here });
    let ask = |params: &Value| links.call(&current.machine, "link.handover", params.clone());
    // A machine `cloud add` set up is reached from here, never the other way.
    let cloud = ctx
        .kernel
        .read(|conn| super::machine::is_cloud(conn, &current.machine))?;
    if cloud {
        params["leave"] = true.into();
        ask(&params)?;
        return Ok(true);
    }
    // Any other may reach this one or not. One this project was moved to has
    // it under the same id, and gives it back all the same; one that has a
    // project of its own keeps it until it can follow it here.
    let sent = current.project == here;
    match ask(&params) {
        Ok(_) => Ok(false),
        Err(why) if sent && why.kind == ErrorKind::Conflict => {
            params["leave"] = true.into();
            match ask(&params) {
                Ok(_) => Ok(true),
                // An older core there refuses to be asked this way.
                Err(e) if e.kind == ErrorKind::InvalidParams => Err(why),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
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
    let leaves = hand_over(links, ctx, &current, &me, &project.id)?;
    links.poke(&current.machine);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let shown = crate::links::blocking(|| {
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
    })?;
    if leaves {
        // Everything is here: what is left there is a copy nobody can reach
        // from there. A failure leaves that copy, and nothing else.
        let gone = json!({ "project": current.project });
        let _ = links.call(&current.machine, "project.remove", gone);
    }
    Ok(shown)
}

pub fn register(table: &mut MethodTable, board: &Board, links: &Arc<Links>) {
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
}
