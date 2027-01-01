//! A team's projects as its devices see them: what each one is, left sealed
//! at the team's home so a teammate can find it and add it here, and what
//! becomes of this core's copies when it leaves the team.

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use keys::roster::Roster;
use keys::seal::{Header, Sealed, open, seal};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::member::{Member, key_err, to_value};
use crate::links::outbox;
use crate::methods::project::{self, Project};

/// The outer id a sealed description is under; a snapshot's is
/// `snapshot-<n>`, so neither can stand for the other.
pub const OUTER: &str = "about";

/// What a sealed description says.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    name: String,
    /// Where its repo is cloned from, without any sign-in in it.
    #[serde(default)]
    origin: Option<String>,
}

/// The repo a folder's `origin` points to, any user name or token dropped.
pub(crate) fn origin(path: &str) -> Option<String> {
    let out = crate::links::blocking(|| {
        std::process::Command::new("git")
            .args(["-C", path, "remote", "get-url", "origin"])
            .output()
    })
    .ok()
    .filter(|o| o.status.success())?;
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!url.is_empty()).then(|| crate::cloud::check::strip_userinfo(&url))
}

/// Leave what `project` is at the team's home, sealed. A home too old to
/// keep it is no reason to refuse the share: `team.projects` tries again.
pub(super) fn describe(
    member: &Member,
    machine: &str,
    list: &Roster,
    sealed_id: &str,
    project: &Project,
) -> Result<(), RpcError> {
    let me = member.secrets.device()?;
    let key = member
        .secrets
        .team_key(&list.team, list.epoch)?
        .ok_or_else(|| RpcError::conflict("no key for the current epoch"))?;
    let about = About {
        name: project.name.clone(),
        origin: origin(&project.path),
    };
    let plain = serde_json::to_vec(&about).map_err(|e| RpcError::internal(e.to_string()))?;
    let header = Header {
        team: list.team.clone(),
        project: sealed_id.to_owned(),
        device: me.id(),
        epoch: list.epoch,
        outer: OUTER.into(),
    };
    let sealed = seal(&key, header, &plain, &me).map_err(|e| key_err(&e))?;
    let params = json!({ "project": sealed_id, "sealed": to_value(&sealed)? });
    match member.links.call(machine, "sealed.putAbout", params) {
        Err(e) if e.kind != ErrorKind::MethodNotFound => Err(e),
        _ => Ok(()),
    }
}

/// Open the description of `sealed_id` stored at `at_ms`, and name the
/// teammate who left it. Its sender must have been a member under its epoch
/// then, as for any sealed change.
fn read_about(
    member: &Member,
    list: &Roster,
    sealed_id: &str,
    raw: &Value,
    at_ms: i64,
) -> Option<(About, String)> {
    let sealed: Sealed = serde_json::from_value(raw.clone()).ok()?;
    let header = &sealed.header;
    if header.team != list.team || header.project != sealed_id || header.outer != OUTER {
        return None;
    }
    let sender = list.sender(&header.device, header.epoch, at_ms)?;
    let key = member.secrets.team_key(&list.team, header.epoch).ok()??;
    let plain = open(&key, &sealed, sender).ok()?;
    let about = serde_json::from_slice(&plain).ok()?;
    Some((about, header.device.clone()))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProjectsParams {
    team: String,
}

/// A project shared with a team.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SharedProject {
    /// What `project.link` takes as `project`, with `machine` and `team`.
    project: String,
    /// Its name; none when nothing says it yet (shared by an older core).
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Where its repo is cloned from, when it has an `origin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    /// The device that shared it, by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    /// The project here that is this one; none until it is added.
    #[serde(skip_serializing_if = "Option::is_none")]
    here: Option<String>,
    /// Changes made here that have not reached the team yet.
    waiting: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SharedList {
    team: String,
    /// The machine that hosts the team.
    machine: String,
    /// Why the host could not be asked; the list is then only what is here.
    #[serde(skip_serializing_if = "Option::is_none")]
    unreachable: Option<String>,
    projects: Vec<SharedProject>,
}

/// This core's copies of `team`'s projects: the project, the sealed one it
/// follows, and how many changes wait to be sent.
fn copies(conn: &Connection, team: &str) -> Result<Vec<(Project, String, usize)>, RpcError> {
    let mut stmt = conn.prepare("SELECT id FROM projects WHERE team = ?1 ORDER BY name")?;
    let ids = stmt
        .query_map([team], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for id in ids {
        let project = project::resolve(conn, &id)?;
        let waiting = outbox::pending(conn, &id)?.len();
        if let Some(home) = project.home.clone() {
            out.push((project, home.project, waiting));
        }
    }
    Ok(out)
}

/// The host's list, or why it has none to give.
fn hosted(member: &Member, machine: &str, team: &str) -> Result<(Roster, Vec<Value>), RpcError> {
    let list = member.roster(machine, team)?;
    let entries = match member
        .links
        .call(machine, "sealed.list", json!({ "team": team }))
    {
        Ok(answer) => answer["entries"].as_array().cloned().unwrap_or_default(),
        Err(e) if e.kind == ErrorKind::MethodNotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok((list, entries))
}

/// Every project shared with the team: those a teammate shared that are not
/// here yet, and those that are. A copy here whose description the home
/// lacks is described now, so projects shared before there were any show up
/// for teammates too.
fn projects(member: &Member, ctx: &Ctx<'_>, p: &ProjectsParams) -> Result<SharedList, RpcError> {
    let machine = Member::machine_of(ctx, &p.team)?;
    let mut here = ctx.kernel.read(|conn| copies(conn, &p.team))?;
    let mut projects = Vec::new();
    let mut unreachable = None;
    match hosted(member, &machine, &p.team) {
        Err(e) => unreachable = Some(e.message),
        Ok((list, entries)) => {
            for entry in &entries {
                let id = entry["project"].as_str().unwrap_or_default();
                let at_ms = entry["aboutMs"].as_i64().unwrap_or(0);
                let about = read_about(member, &list, id, &entry["about"], at_ms);
                let mine = here
                    .iter()
                    .position(|(_, sealed, _)| sealed == id)
                    .map(|i| here.remove(i));
                if let (None, Some((project, ..))) = (&about, &mine) {
                    let _ = describe(member, &machine, &list, id, project);
                }
                let by = about.as_ref().and_then(|(_, device)| {
                    ctx.kernel
                        .read(|conn| Ok(super::members::name_on(conn, &p.team, device)))
                        .ok()
                        .flatten()
                });
                let (named, origin) = about
                    .map(|(a, _)| (project::check_name(&a.name).ok(), a.origin))
                    .unwrap_or_default();
                projects.push(SharedProject {
                    project: id.to_owned(),
                    name: mine.as_ref().map(|(p, ..)| p.name.clone()).or(named),
                    origin,
                    by,
                    waiting: mine.as_ref().map_or(0, |(.., waiting)| *waiting),
                    here: mine.map(|(p, ..)| p.id),
                });
            }
        }
    }
    projects.extend(
        here.into_iter()
            .map(|(project, sealed, waiting)| SharedProject {
                project: sealed,
                name: Some(project.name),
                origin: None,
                by: None,
                here: Some(project.id),
                waiting,
            }),
    );
    Ok(SharedList {
        team: p.team.clone(),
        machine,
        unreachable,
        projects,
    })
}

/// Make this core the home of its copies of `team`'s projects, with the
/// changes it had not sent yet, so leaving a team loses no board.
pub(super) fn keep_copies(member: &Member, ctx: &Ctx<'_>, team: &str) -> Result<(), RpcError> {
    let me = member.secrets.device()?.id();
    ctx.kernel.write(|w| {
        for (project, ..) in copies(w.conn(), team)? {
            let queued = outbox::pending(w.conn(), &project.id)?;
            member.homes.with(&project.id, |log| {
                for (_, q) in &queued {
                    log.submit(&q.cid, &q.actor, q.at_ms, &q.command)?;
                }
                Ok(())
            })?;
            for (seq, _) in queued {
                outbox::done(w.conn(), seq)?;
            }
            w.conn().execute(
                "UPDATE projects SET home_machine = NULL, home_project = NULL, team = NULL,
                                     newer_rules = NULL WHERE id = ?1",
                [&project.id],
            )?;
            w.emit(
                "board.reset",
                &crate::links::worker::BoardReset {
                    project: project.id.clone(),
                },
            )?;
            // Teammates' sessions go with the team; tell whoever shows them.
            let sessions = member
                .homes
                .with(&project.id, |log| Ok(log.state().sessions.clone()))?;
            for (key, seen) in sessions {
                if seen.device.as_ref().is_some_and(|d| *d != me) {
                    crate::links::teammates::emit(w, &project.id, &key, None, Some(&me))?;
                }
            }
        }
        Ok(())
    })
}

pub fn register(table: &mut MethodTable, member: &Member) {
    let m = member.clone();
    table.add(
        method(
            "team.projects",
            "The projects shared with a team: which are here, and which a teammate shared that \
             you can add with `project.link`.",
            move |ctx, p: ProjectsParams| projects(&m, ctx, &p),
        )
        .positional(&["team"]),
    );
}
