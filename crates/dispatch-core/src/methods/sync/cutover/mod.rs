//! The Linear cutover (N1, N2 of `docs/plans/2026-12-06-linear-parity.md`).
//!
//! `linear.import` brings the whole team: `integrate::linear::plan` decides
//! from what Linear holds and what the board holds which people, labels,
//! statuses, cycles, initiatives, issues (with their Linear numbers),
//! relations, links, comments and documents (as nested team docs) are
//! still missing, and `apply` makes them
//! through the core's own methods. The sync's import then pairs every issue
//! with its task, so later passes never copy one again. Running it twice
//! makes nothing the second time.
//!
//! `linear.cutover` imports, checks nothing is left, and then forgets the
//! connection: the board stops syncing, and every task keeps its link to
//! its issue. `linear.open` turns a pasted Linear link or key into the task.

mod apply;
mod csv;
mod have;
#[cfg(test)]
mod team;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use integrate::containers::Containers;
use integrate::engine::Summary;
use integrate::linear::plan::{self, Count, DocLine, Plan};
use integrate::tracker::Provider;
use integrate::workspace::Workspace;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use apply::{Applied, apply};
pub use have::have;

use super::extras::import_with;
use super::local::BoardLocal;
use super::run::Remote;
use super::store::{self, Linked};
use crate::homes::status_model;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

/// What an import did, kind by kind against Linear.
#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    /// Linear was read and nothing changed: `counts` and `documents` say
    /// what would come over.
    pub dry_run: bool,
    /// Per kind (`issues`, `people`, `labels`, `statuses`, `cycles`,
    /// `initiatives`, `links`, `comments`, `documents`): how many Linear
    /// has, how many the board held, and how many this import made.
    pub counts: BTreeMap<String, Count>,
    /// Every Linear document of the team, parents first, with its depth,
    /// container, the tasks it links to, and whether a doc held it before.
    pub documents: Vec<DocLine>,
    pub applied: Applied,
    /// Issues left to another project on this core, by key.
    pub skipped: Vec<String>,
    /// Lists Linear stopped paging; what was read came over.
    pub truncated: Vec<String>,
    /// Steps a fresh plan still finds afterwards: 0 when all came over.
    pub remaining: usize,
    /// The sync's own import, which pairs each issue with its task.
    pub sync: Summary,
}

/// The whole import over a connection: see the module doc.
pub fn import(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    ws: &dyn Workspace,
) -> Result<Imported, RpcError> {
    let mut out = Imported::default();
    if linked.settings.mapping.containers {
        containers(board, ctx, project, linked, ws);
    }
    match ws.export() {
        Ok(export) => {
            let elsewhere = have::elsewhere(board, ctx, linked);
            let planned = plan::plan(&export, &have(board, ctx, project, elsewhere.clone())?);
            remember_people(ctx, linked, &planned)?;
            out.applied = apply(board, ctx, project, &planned);
            out.counts = planned.counts;
            out.skipped = planned.skipped;
            out.documents = planned.documents;
            out.truncated.clone_from(&export.truncated);
            out.sync = import_with(board, ctx, project, linked, remote)?;
            let again = plan::plan(&export, &have(board, ctx, project, elsewhere)?);
            out.remaining = again.steps.len();
        }
        Err(e) => {
            out.applied
                .errors
                .push(format!("Linear export: {}", e.message));
            out.sync = import_with(board, ctx, project, linked, remote)?;
        }
    }
    Ok(out)
}

/// What an import would bring, reading Linear and changing nothing.
pub fn dry_import(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &Linked,
    ws: &dyn Workspace,
) -> Result<Imported, RpcError> {
    let export = ws.export().map_err(|e| super::tools::failed(&e))?;
    let elsewhere = have::elsewhere(board, ctx, linked);
    let planned = plan::plan(&export, &have(board, ctx, project, elsewhere)?);
    Ok(Imported {
        dry_run: true,
        remaining: planned.steps.len(),
        counts: planned.counts,
        documents: planned.documents,
        skipped: planned.skipped,
        truncated: export.truncated,
        ..Imported::default()
    })
}

/// Projects and milestones first, so issues find their place.
fn containers(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    ws: &dyn Workspace,
) {
    let Ok(model) = status_model(std::path::Path::new(&project.path)) else {
        return;
    };
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
        elsewhere: super::local::links_elsewhere(board, ctx, linked),
    };
    let _ = Containers {
        local: &mut local,
        workspace: ws,
        state: &mut linked.state,
        now_ms: kernel::now_ms(),
        people: &linked.settings.mapping.people,
    }
    .run(true);
}

/// The people the plan matched, in the connection's mapping, so the sync
/// maps assignees both ways. A mapping already there is kept.
fn remember_people(ctx: &Ctx<'_>, linked: &mut Linked, planned: &Plan) -> Result<(), RpcError> {
    let before = linked.settings.mapping.people.len();
    for (handle, user) in &planned.people {
        linked
            .settings
            .mapping
            .people
            .entry(handle.clone())
            .or_insert_with(|| user.clone());
    }
    if linked.settings.mapping.people.len() == before {
        return Ok(());
    }
    ctx.kernel.write(|w| {
        store::save(
            w.conn(),
            &linked.project,
            linked.provider,
            &linked.token,
            &linked.settings,
        )
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CutoverParams {
    project: String,
    /// Read Linear and answer what would come over, changing nothing.
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Cutover {
    /// Linear was read and nothing changed.
    dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    imported: Option<Imported>,
    /// For a dry run: per kind, what Linear has and what would come over.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    counts: BTreeMap<String, Count>,
    /// The connection was forgotten: the board no longer syncs.
    frozen: bool,
    /// Why it was not frozen.
    #[serde(skip_serializing_if = "Option::is_none")]
    held: Option<String>,
}

fn cutover(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    ws: &dyn Workspace,
    dry_run: bool,
) -> Result<Cutover, RpcError> {
    if dry_run {
        let export = ws.export().map_err(|e| super::tools::failed(&e))?;
        let elsewhere = have::elsewhere(board, ctx, linked);
        let planned = plan::plan(&export, &have(board, ctx, project, elsewhere)?);
        return Ok(Cutover {
            dry_run,
            imported: None,
            counts: planned.counts,
            frozen: false,
            held: None,
        });
    }
    let imported = import(board, ctx, project, linked, remote, ws)?;
    let held = if !imported.applied.errors.is_empty() {
        Some(format!(
            "{} step(s) failed; run it again",
            imported.applied.errors.len()
        ))
    } else if imported.remaining > 0 {
        Some(format!(
            "{} step(s) still to bring over; run it again",
            imported.remaining
        ))
    } else {
        None
    };
    let frozen = held.is_none();
    if frozen {
        ctx.kernel
            .write(|w| store::remove(w.conn(), &project.id, Provider::Linear))?;
    }
    Ok(Cutover {
        dry_run,
        imported: Some(imported),
        counts: BTreeMap::new(),
        frozen,
        held,
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OpenParams {
    /// A Linear link (`https://linear.app/…/issue/DIS-123/…`) or key.
    url: String,
    /// Look only in this project.
    project: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Opened {
    project: String,
    task: String,
    key: String,
}

/// The task a Linear link or key names, in the projects the caller reads.
fn open(board: &Board, ctx: &Ctx<'_>, p: &OpenParams) -> Result<Option<Opened>, RpcError> {
    let key = plan::key_in(&p.url)
        .ok_or_else(|| RpcError::invalid_params("not a Linear issue link or key"))?;
    let projects: Vec<Project> = match &p.project {
        Some(name) => vec![Board::project_to_read(ctx, name)?],
        None => ctx
            .kernel
            .read(project::all)?
            .into_iter()
            .filter(|pr| Board::project_to_read(ctx, &pr.id).is_ok())
            .collect(),
    };
    for pr in projects {
        let Ok(own) = crate::methods::task::keys::project_key(&pr) else {
            continue;
        };
        let found = ctx.kernel.read(|conn| {
            board.read(conn, &pr, |state, _| {
                Ok(home::model::keys::resolve(state, &own, &key))
            })
        })?;
        if let Some(task) = found {
            return Ok(Some(Opened {
                project: pr.id.clone(),
                task,
                key,
            }));
        }
    }
    Ok(None)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    csv::register(table, board);
    let b = board.clone();
    table.add(
        method(
            "linear.cutover",
            "Move the project off Linear: import everything (people, labels, statuses, \
             cycles, initiatives, every issue with its number, relations, links and \
             comments), check nothing is left, then forget the connection so the board stops \
             syncing. Tasks keep their links, so Linear keys and links still open them. \
             --dry-run reads Linear and changes nothing.",
            move |ctx: &Ctx<'_>, p: CutoverParams| {
                super::extras::over_network(
                    &b,
                    ctx,
                    &p.project,
                    true,
                    |project, linked, remote, ws| {
                        cutover(&b, ctx, project, linked, remote, ws, p.dry_run)
                    },
                )
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "linear.open",
            "The task a pasted Linear link or key (`DIS-123`) names, in the projects you can \
             read. Null when none has it.",
            move |ctx: &Ctx<'_>, p: OpenParams| open(&b, ctx, &p),
        )
        .positional(&["url"])
        .access(Access::Session),
    );
}
