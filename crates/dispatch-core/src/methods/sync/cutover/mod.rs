//! The Linear cutover (N1, N2 of `docs/plans/2026-12-06-linear-parity.md`).
//!
//! `linear.import` brings the whole team: `integrate::linear::plan` decides
//! from what Linear holds and what the board holds which people, labels,
//! statuses, cycles, initiatives, issues (with their Linear numbers),
//! relations, links and comments are still missing, and `apply` makes them
//! through the core's own methods. The sync's import then pairs every issue
//! with its task, so later passes never copy one again. Running it twice
//! makes nothing the second time.

mod apply;
mod have;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use integrate::containers::Containers;
use integrate::engine::Summary;
use integrate::linear::plan::{self, Count, Plan};
use integrate::workspace::Workspace;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;

pub use apply::{Applied, apply};
pub use have::have;

use super::extras::import_with;
use super::local::BoardLocal;
use super::run::Remote;
use super::store::{self, Linked};
use crate::homes::status_model;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// What an import did, kind by kind against Linear.
#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    /// Per kind (`issues`, `people`, `labels`, `statuses`, `cycles`,
    /// `initiatives`, `links`, `comments`): how many Linear has, how many
    /// the board held, and how many this import made.
    pub counts: BTreeMap<String, Count>,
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
