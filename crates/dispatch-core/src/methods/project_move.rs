//! `project.move`: make another of your machines a project's home, for a
//! machine that cannot reach this one (a server, from a Mac).
//!
//! `project.home --here` asks the old home for its log, so it needs a way
//! back. Here everything goes the way the pipe already goes: that machine
//! clones the repo, this core puts the move in the project's line and links
//! to the new home in one step, then hands over the whole board. From the
//! move on, changes made here are queued for the new home, so a hand-over
//! cut short loses nothing: moving again finishes it.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use home::{Command, HomeAt};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use sequence::{Kept, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::machine::machine_id;
use super::project::{self, Home, Project};
use super::task::board::Board;
use crate::links::Links;
use crate::links::worker::BoardReset;
use crate::update::decide::parse_version;

/// Where a project's settings are, in its folder.
const CONFIG: &str = ".dispatch/config.yml";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MoveParams {
    /// The project: its id, name or folder here.
    project: String,
    /// The machine that becomes its home, as `machine list` names it.
    to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Moved {
    project: String,
    /// Where its home is now.
    machine: String,
    /// Its folder there.
    path: String,
    /// Attached files copied there.
    files: usize,
    /// What still needs the person.
    notes: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReceiveParams {
    /// The project's id, which it keeps.
    project: String,
    name: String,
    /// Its folder on this machine.
    path: String,
    /// The version of the core sending it: a board is only taken from one
    /// this core is at least as new as.
    version: String,
    /// The whole board, its move here included. Without it, only say
    /// whether the project could be taken.
    snapshot: Option<Value>,
    /// `.dispatch/config.yml`, written when its folder here has none.
    config: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Received {
    /// Whether the project is at home here now.
    home: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FileParams {
    project: String,
    /// The file's name: its SHA-256 and extension.
    name: String,
    /// Its bytes, base64. Without them, only say whether it is here.
    data: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FileHeld {
    held: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LogParams {
    project: String,
    /// Entries of the project's log from before it came here, newest first.
    #[serde(default)]
    entries: Vec<Value>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LogHeld {
    /// The oldest entry here; everything before it is still missing.
    oldest: u64,
}

/// Entries of a log sent at once.
const LOG_PAGE: u32 = 200;

/// Whether a core of `mine` can take a board from one of `theirs`: an older
/// one could drop what it does not know.
fn new_enough(mine: &str, theirs: &str) -> bool {
    mine == theirs
        || matches!((parse_version(mine), parse_version(theirs)), (Some(m), Some(t)) if m >= t)
}

/// On the new home: take the project, or say why not.
fn receive(board: &Board, ctx: &Ctx<'_>, p: &ReceiveParams) -> Result<Received, RpcError> {
    if !project::is_project_id(&p.project) {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not a project id",
            p.project
        )));
    }
    if !new_enough(kernel::VERSION, &p.version) {
        return Err(RpcError::new(
            ErrorKind::Incompatible,
            format!(
                "this machine runs dispatch-core {}, older than the {} sending the project",
                kernel::VERSION,
                p.version
            ),
        )
        .hint("Update it first: `dispatch-core update` there."));
    }
    let path = project::canonical_dir(&p.path)?;
    let name = project::check_name(&p.name)?;
    let held = ctx.kernel.read(|conn| project::find(conn, &p.project))?;
    match &held {
        // Taken before: never put an older board over it.
        Some(held) if held.home.is_none() => return Ok(Received { home: true }),
        Some(_) => {}
        None => free(ctx, &path, &name)?,
    }
    let Some(snapshot) = &p.snapshot else {
        return Ok(Received { home: false });
    };
    let snapshot: Snapshot = serde_json::from_value(snapshot.clone())
        .map_err(|e| RpcError::invalid_params(format!("snapshot: {e}")))?;
    let me = ctx.kernel.read(machine_id)?;
    let moved = &snapshot.state["home"];
    if moved["machine"] != me.as_str() || moved["project"] != p.project.as_str() {
        return Err(RpcError::invalid_params("that board was not moved here"));
    }
    ctx.kernel.write(|w| {
        board.homes.with(&p.project, |log| log.restore(&snapshot))?;
        if held.is_some() {
            w.conn().execute(
                "UPDATE projects SET home_machine = NULL, home_project = NULL WHERE id = ?1",
                [&p.project],
            )?;
        } else {
            project::insert_as(w, p.project.clone(), &path, &name, None)?;
        }
        reset(w, &p.project)
    })?;
    if let Some(config) = &p.config {
        write_config(&path, config)?;
    }
    Ok(Received { home: true })
}

/// Refuse a folder or a name another project here has.
fn free(ctx: &Ctx<'_>, path: &Path, name: &str) -> Result<(), RpcError> {
    let path = path.to_string_lossy();
    let taken = ctx.kernel.read(|conn| {
        Ok(match project::find(conn, &path)? {
            Some(p) => Some(p),
            None => project::find(conn, name)?,
        })
    })?;
    match taken {
        None => Ok(()),
        Some(other) => Err(RpcError::conflict(format!(
            "that machine already has a project `{}` in {}",
            other.name, other.path
        ))
        .hint(
            "Remove it there first (`project remove <name> --on <machine>`), if it is not needed.",
        )),
    }
}

fn reset(w: &mut kernel::Write<'_>, project: &str) -> Result<(), RpcError> {
    w.emit(
        "board.reset",
        &BoardReset {
            project: project.to_owned(),
        },
    )?;
    Ok(())
}

/// The project's settings, when its clone lacks them: a file git ignores or
/// that was never committed.
fn write_config(path: &Path, text: &str) -> Result<(), RpcError> {
    let file = path.join(CONFIG);
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(path.join(".dispatch"))
        .and_then(|()| std::fs::write(&file, text))
        .map_err(|e| RpcError::internal(format!("write {}: {e}", file.display())))
}

/// Whether `name` is one an attached file gets: 64 hex digits and a short
/// extension, so it is safe as a file name.
fn is_file_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(hash, ext)| {
        hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// On the new home: hold one attached file, or say whether it is held.
fn file(board: &Board, ctx: &Ctx<'_>, p: &FileParams) -> Result<FileHeld, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    if !is_file_name(&p.name) {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not an attached file's name",
            p.name
        )));
    }
    let dir = board.homes.attachments(&project.id);
    let at = dir.join(&p.name);
    let Some(data) = &p.data else {
        return Ok(FileHeld { held: at.exists() });
    };
    let bytes = STANDARD
        .decode(data)
        .map_err(|e| RpcError::invalid_params(format!("data: {e}")))?;
    let hash = docs::model::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    if !p.name.starts_with(&hash) {
        return Err(RpcError::invalid_params("the bytes are not that file's"));
    }
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&at, &bytes))
        .map_err(|e| RpcError::internal(format!("store {}: {e}", p.name)))?;
    Ok(FileHeld { held: true })
}

/// On the new home: take what the log held before the move, so a task's
/// history is all here.
fn log(board: &Board, ctx: &Ctx<'_>, p: LogParams) -> Result<LogHeld, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    if project.home.is_some() {
        return Err(RpcError::conflict("this machine is not the project's home"));
    }
    let entries = p
        .entries
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<Kept>, _>>()
        .map_err(|e| RpcError::invalid_params(format!("entries: {e}")))?;
    // Inside a write, so nothing else changes the log meanwhile.
    ctx.kernel.write(|_| {
        board.homes.with(&project.id, |log| {
            log.fill(&entries)?;
            Ok(LogHeld {
                oldest: log.oldest()?,
            })
        })
    })
}

/// The machine named `to`, as the id its core reported, if it is up.
fn reached(links: &Links, to: &str) -> Result<String, RpcError> {
    if links.servers().contains_key(to) {
        return Err(RpcError::invalid_params(format!(
            "`{to}` is a Dispatch server: it stores sealed work and runs no core"
        ))
        .hint("Name a machine that `cloud add` or `machine add --target` set up."));
    }
    // Asks it something, so a machine that is not there says why.
    links.call(to, "core.status", json!({}))?;
    links.status(to).machine_id.ok_or_else(|| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!("`{to}` did not say which machine it is"),
        )
        .hint("Update dispatch-core there, then try again.")
    })
}

/// Refuse what cannot be moved: a project whose home is on a third machine,
/// or a team's, whose home is the team's host.
fn movable(ctx: &Ctx<'_>, project: &Project, to: &str) -> Result<(), RpcError> {
    let team: Option<String> = ctx.kernel.read(|conn| {
        Ok(conn.query_row(
            "SELECT team FROM projects WHERE id = ?1",
            [&project.id],
            |r| r.get(0),
        )?)
    })?;
    if let Some(team) = team {
        return Err(RpcError::conflict(format!(
            "`{}` is your team's: its board is already on every device",
            project.name
        ))
        .hint(format!(
            "Join the machine to the team: `dispatch-core cloud join {to} --teams {team}`."
        )));
    }
    match &project.home {
        Some(home) if home.machine != to => Err(RpcError::conflict(format!(
            "`{}`'s home is on `{}`",
            project.name, home.machine
        ))
        .hint("Bring it here first: `dispatch-core project home <project> --here`.")),
        _ => Ok(()),
    }
}

/// Put the move in the project's line and link it to its new home, in one
/// write, so no change made here can come between the two.
fn leave(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    to: &str,
    id: &str,
) -> Result<Snapshot, RpcError> {
    let home = HomeAt {
        machine: id.to_owned(),
        project: project.id.clone(),
    };
    let now = kernel::now_ms();
    let cid = format!("move:{id}:{now}");
    let device = board.homes.device();
    ctx.kernel.write(|w| {
        let snapshot = board.homes.with(&project.id, |log| {
            let out = log.submit(&cid, "system:link", now, &Command::MoveHome { home })?;
            super::task::board::emit(w, &project.id, out.events, log.state(), device)?;
            log.snapshot()
        })?;
        let home = Home {
            machine: to.to_owned(),
            project: project.id.clone(),
        };
        w.conn().execute(
            "UPDATE projects SET home_machine = ?1, home_project = ?2 WHERE id = ?3",
            (&home.machine, &home.project, &project.id),
        )?;
        reset(w, &project.id)?;
        Ok(snapshot)
    })
}

/// Copy the project's attached files; how many are there now, and the names
/// of those that are not.
fn send_files(board: &Board, links: &Links, to: &str, project: &str) -> (usize, usize) {
    let (mut sent, mut lost) = (0, 0);
    let files = std::fs::read_dir(board.homes.attachments(project));
    for entry in files.into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_file_name(&name) {
            continue;
        }
        let ask = json!({ "project": project, "name": name });
        let held = links.call(to, "link.file", ask.clone());
        let ok = match held {
            Ok(v) if v["held"] == true => true,
            Ok(_) => std::fs::read(entry.path()).is_ok_and(|bytes| {
                let mut ask = ask;
                ask["data"] = STANDARD.encode(bytes).into();
                links.call(to, "link.file", ask).is_ok()
            }),
            Err(_) => false,
        };
        if ok { sent += 1 } else { lost += 1 }
    }
    (sent, lost)
}

/// Send what the new home's log lacks from before the move, newest first, so
/// what is there is never missing a middle.
fn send_log(board: &Board, links: &Links, to: &str, project: &str) -> Result<(), RpcError> {
    let oldest = |v: &Value| v["oldest"].as_u64().unwrap_or(0);
    let mut before = oldest(&links.call(to, "link.log", json!({ "project": project }))?);
    loop {
        let page = board
            .homes
            .with(project, |log| log.kept_before(before, LOG_PAGE))?;
        if page.is_empty() {
            return Ok(());
        }
        let ask = json!({ "project": project, "entries": page });
        before = oldest(&links.call(to, "link.log", ask)?);
    }
}

/// Approve there what the person approved here, so that what fired here fires
/// there: each machine keeps its own approvals, by the exact version it was
/// shown, and that version just went over with the board. How many of them
/// could not be.
fn send_approvals(
    ctx: &Ctx<'_>,
    links: &Links,
    to: &str,
    project: &str,
) -> Result<usize, RpcError> {
    let listed = ctx
        .kernel
        .table()
        .call(ctx, "automation.list", json!({ "project": project }))?;
    let approved = listed["automations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["approved"] == true);
    let mut left = 0;
    for a in approved {
        let ask = json!({ "project": project, "automation": a["id"],
                          "fingerprint": a["fingerprint"] });
        if links.call(to, "automation.approve", ask).is_err() {
            left += 1;
        }
    }
    Ok(left)
}

/// Commits here that no remote has: the clone there will not have them.
fn unpushed(project: &Project) -> Option<String> {
    let ahead = runner::git::git(
        Path::new(&project.path),
        &["rev-list", "--count", "--branches", "--not", "--remotes"],
    )
    .ok()?;
    match ahead.trim() {
        "" | "0" => None,
        n => Some(format!(
            "{n} commits here are on no remote, so agents there will not see them: push what they need."
        )),
    }
}

fn move_to(board: &Board, links: &Links, ctx: &Ctx<'_>, p: &MoveParams) -> Result<Moved, RpcError> {
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    movable(ctx, &project, &p.to)?;
    let id = reached(links, &p.to)?;
    let path = crate::cloud::place::clone_there(links, &p.to, &project)?;
    let mut take = json!({ "project": project.id, "name": project.name, "path": path,
                           "version": kernel::VERSION });
    // Everything that could be refused is, before anything changes here.
    links
        .call(&p.to, "link.receive", take.clone())
        .map_err(|e| {
            if e.kind == ErrorKind::MethodNotFound {
                RpcError::new(
                    ErrorKind::Incompatible,
                    format!(
                        "`{}` runs an older dispatch-core that cannot take a project",
                        p.to
                    ),
                )
                .hint("Update it first: `dispatch-core update` there.")
            } else {
                e
            }
        })?;
    let snapshot = if project.home.is_none() {
        leave(board, ctx, &project, &p.to, &id)?
    } else {
        // Moved before, and perhaps cut short: that machine says.
        board.homes.with(&project.id, |log| log.snapshot())?
    };
    take["snapshot"] =
        serde_json::to_value(&snapshot).map_err(|e| RpcError::internal(e.to_string()))?;
    if let Ok(config) = std::fs::read_to_string(Path::new(&project.path).join(CONFIG)) {
        take["config"] = config.into();
    }
    links.call(&p.to, "link.receive", take).map_err(|e| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!(
                "`{}` has not taken `{}` yet: {}",
                p.to, project.name, e.message
            ),
        )
        .hint("Nothing is lost: changes wait here. Move it again to finish.")
    })?;
    links.poke(&p.to);
    let (files, lost) = send_files(board, links, &p.to, &project.id);
    let mut notes: Vec<String> = unpushed(&project).into_iter().collect();
    if let Err(e) = send_log(board, links, &p.to, &project.id) {
        notes.push(format!(
            "The tasks' older history could not be copied ({}). Move it again to finish.",
            e.message
        ));
    }
    let unapproved = send_approvals(ctx, links, &p.to, &project.id)?;
    if unapproved > 0 {
        notes.push(format!(
            "{unapproved} automations will not fire there until you approve them there. Move it again to try them again."
        ));
    }
    if lost > 0 {
        notes.push(format!(
            "{lost} attached files could not be copied. Move it again to try them again."
        ));
    }
    Ok(Moved {
        project: project.name,
        machine: p.to.clone(),
        path: path.to_string_lossy().into_owned(),
        files,
        notes,
    })
}

fn render_moved(v: &Value) -> String {
    let word = |k: &str| v[k].as_str().unwrap_or("").to_owned();
    let mut lines = vec![format!(
        "{}'s home is on {} now, in {}.",
        word("project"),
        word("machine"),
        word("path")
    )];
    lines.extend(
        v["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_owned)),
    );
    lines.join("\n")
}

pub fn register(table: &mut MethodTable, board: &Board, links: &Arc<Links>) {
    let (b, l) = (board.clone(), links.clone());
    table.add(
        method(
            "project.move",
            "Make another of your machines a project's home, so it goes on there with this one \
             off.\n\nThat machine clones the repo and takes the board, docs and memory; \
             schedules and automations fire there. This machine keeps a linked copy that \
             queues changes while it is out of reach. `project home <project> --here` brings \
             it back.",
            move |ctx, p: MoveParams| move_to(&b, &l, ctx, &p),
        )
        .positional(&["project"])
        .cli_fills(&["project"])
        .render(render_moved),
    );
    let b = board.clone();
    table.add(method(
        "link.receive",
        "For a core moving a project here: take it, with its whole board. Without the board, \
         say whether it could be taken.",
        move |ctx, p: ReceiveParams| receive(&b, ctx, &p),
    ));
    let b = board.clone();
    table.add(method(
        "link.log",
        "For a core moving a project here: take its log from before the move, newest first, and \
         say how far back it goes.",
        move |ctx, p: LogParams| log(&b, ctx, p),
    ));
    let b = board.clone();
    table.add(method(
        "link.file",
        "For a core moving a project here: hold one of its attached files, or say whether it \
         is held.",
        move |ctx, p: FileParams| file(&b, ctx, &p),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_goes_only_to_a_core_at_least_as_new() {
        assert!(new_enough("1.0.35", "1.0.35"));
        assert!(new_enough("1.1.0", "1.0.35"));
        assert!(!new_enough("1.0.34", "1.0.35"));
        // A build that is no release takes only its own.
        assert!(new_enough("0.1.0-dev", "0.1.0-dev"));
        assert!(!new_enough("0.1.0-dev", "1.0.0"));
    }

    #[test]
    fn only_a_hash_and_an_extension_names_an_attached_file() {
        let hash = "a".repeat(64);
        assert!(is_file_name(&format!("{hash}.png")));
        for bad in [
            hash.clone(),
            format!("../{hash}.png"),
            format!("{hash}.p/g"),
            format!("{hash}."),
            "x.png".into(),
        ] {
            assert!(!is_file_name(&bad), "{bad}");
        }
    }
}
