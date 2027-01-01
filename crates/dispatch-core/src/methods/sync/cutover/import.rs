//! The import over a connection, phase by phase: read the team, save what
//! is missing a page at a time, then let the sync pair each issue with its
//! task. With a ticket it waits its turn, reports each phase, and stops at
//! a cancel.

use std::collections::BTreeSet;
use std::sync::Arc;

use integrate::containers::{ContainerSummary, Containers};
use integrate::linear::plan::{self, Plan, Step};
use integrate::watch::Watch;
use integrate::workspace::Workspace;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::Imported;
use super::apply::saved;
use super::have::{self, have};
use crate::homes::status_model;
use crate::methods::project::Project;
use crate::methods::sync::extras::import_with;
use crate::methods::sync::importing::{self, ImportWatch, Phase, Ticket};
use crate::methods::sync::local::BoardLocal;
use crate::methods::sync::run::Remote;
use crate::methods::sync::store::{self, Linked};
use crate::methods::task::board::Board;

/// The import as `linear.import` runs it: in its turn, its status kept and
/// said as it goes, and Linear's reads followed (`follow` hands the client
/// its watcher), so a rate limit or a network failure waits and tries
/// again.
pub fn followed(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    ws: &dyn Workspace,
    follow: impl FnOnce(Arc<dyn Watch>),
) -> Result<Imported, RpcError> {
    let ticket = importing::start(board, &project.id)?;
    follow(Arc::new(ImportWatch {
        ticket: ticket.clone(),
    }));
    importing::said(ctx.kernel, &ticket, || {
        import(board, ctx, project, linked, remote, ws, Some(&ticket))
    })
}

fn enter(ticket: Option<&Ticket>, phase: Phase, total: Option<usize>) {
    if let Some(t) = ticket {
        let now = kernel::now_ms();
        t.update(now, |p| p.enter(phase, total.map(|n| n as u64), now));
    }
}

fn stopped(ticket: Option<&Ticket>, mut out: Imported) -> Imported {
    if let Some(t) = ticket {
        t.finish(Phase::Cancelled, kernel::now_ms());
    }
    out.cancelled = true;
    out
}

/// The whole import over a connection: see the module doc of `cutover`.
pub fn import(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    ws: &dyn Workspace,
    ticket: Option<&Ticket>,
) -> Result<Imported, RpcError> {
    let mut out = Imported::default();
    if ticket.is_some_and(|t| !t.wait_turn()) {
        return Ok(stopped(ticket, out));
    }
    let cancelled = || ticket.is_some_and(Ticket::cancelled);
    enter(ticket, Phase::Reading, None);
    // Projects and milestones come over on every import, whatever the sync
    // keeps in step afterwards; what went wrong is said, not dropped.
    let made = containers(board, ctx, project, linked, ws);
    if let Some(t) = ticket {
        for e in &made.errors {
            t.update(kernel::now_ms(), |p| p.error(e.clone()));
        }
    }
    out.applied.errors.extend(made.errors.iter().cloned());
    out.containers = Some(made);
    let export = ws.export();
    if cancelled() {
        return Ok(stopped(ticket, out));
    }
    let mut total = None;
    match export {
        Ok(export) => {
            let elsewhere = have::elsewhere(board, ctx, linked);
            let planned = plan::plan(&export, &have(board, ctx, project, elsewhere.clone())?);
            remember_people(ctx, linked, &planned)?;
            enter(ticket, Phase::Saving, Some(planned.steps.len()));
            let edited = edited_here(board, project, linked)?;
            out.applied = saved(board, ctx, project, &planned, ticket);
            account(board, project, linked, &planned, &edited)?;
            out.counts = planned.counts;
            out.skipped = planned.skipped;
            out.documents = planned.documents;
            out.truncated.clone_from(&export.truncated);
            out.others_initiatives
                .clone_from(&export.others_initiatives);
            for e in &export.unread {
                let error = format!("Linear did not give {e}");
                if let Some(t) = ticket {
                    t.update(kernel::now_ms(), |p| p.error(error.clone()));
                }
                out.applied.errors.push(error);
            }
            if out.applied.cancelled {
                out.remaining = planned.steps.len() - out.applied.done;
                return Ok(stopped(ticket, out));
            }
            total = Some(export.issues.len());
            enter(ticket, Phase::Pairing, total);
            out.sync = pair(board, ctx, project, linked, remote)?;
            let again = plan::plan(&export, &have(board, ctx, project, elsewhere)?);
            out.remaining = again.steps.len();
        }
        Err(e) => {
            let error = format!("Linear export: {}", e.message);
            if let Some(t) = ticket {
                t.update(kernel::now_ms(), |p| p.error(error.clone()));
            }
            out.applied.errors.push(error);
            enter(ticket, Phase::Pairing, total);
            out.sync = pair(board, ctx, project, linked, remote)?;
        }
    }
    if cancelled() {
        return Ok(stopped(ticket, out));
    }
    if let Some(t) = ticket {
        let failed = out
            .applied
            .errors
            .iter()
            .any(|e| e.starts_with("Linear export"));
        for e in &out.sync.errors {
            t.update(kernel::now_ms(), |p| p.error(e.clone()));
        }
        t.update(kernel::now_ms(), |p| {
            if let Some(n) = total {
                p.done = n as u64;
            }
        });
        t.finish(
            if failed { Phase::Failed } else { Phase::Done },
            kernel::now_ms(),
        );
    }
    Ok(out)
}

/// The tasks someone edited here since the sync last accounted for them,
/// read before the import writes anything of its own.
fn edited_here(
    board: &Board,
    project: &Project,
    linked: &Linked,
) -> Result<BTreeSet<String>, RpcError> {
    let pushed = &linked.state.pushed;
    board.read_replica(project, |log| {
        let tasks = &log.state().tasks;
        Ok(pushed
            .iter()
            .filter(|(id, seen)| {
                let updated = tasks.get(*id).and_then(|t| t.fields.get("updated"));
                updated.is_some_and(|u| u.value.as_str() != Some(seen.as_str()))
            })
            .map(|(id, _)| id.clone())
            .collect())
    })
}

/// The tasks a step writes: its own, and those its relations name, since
/// the board keeps a relation on both of its ends.
fn written(step: &Step) -> Vec<&str> {
    let (id, fields) = match step {
        Step::Create { id, .. } | Step::Link { id, .. } | Step::Comment { id, .. } => (id, None),
        Step::Set { id, fields } => (id, Some(fields)),
        _ => return Vec::new(),
    };
    let named = ["relatedTo", "blockedBy", "duplicateOf", "parent"]
        .into_iter()
        .filter_map(|relation| fields?.get(relation))
        .flat_map(|value| match value {
            Value::Array(ids) => ids.iter().collect(),
            one => vec![one],
        })
        .filter_map(Value::as_str);
    std::iter::once(id.as_str()).chain(named).collect()
}

/// Tell the sync that what this import wrote is Linear's, not an edit made
/// here, so pairing takes Linear's side and notes no conflict. A task
/// someone had already edited (`edited`) stays theirs to settle.
fn account(
    board: &Board,
    project: &Project,
    linked: &mut Linked,
    planned: &Plan,
    edited: &BTreeSet<String>,
) -> Result<(), RpcError> {
    let updated = board.read_replica(project, |log| {
        let tasks = &log.state().tasks;
        Ok(planned
            .steps
            .iter()
            .flat_map(written)
            .filter(|id| !edited.contains(*id))
            .filter_map(|id| {
                let updated = &tasks.get(id)?.fields.get("updated")?.value;
                Some((id.to_owned(), updated.as_str()?.to_owned()))
            })
            .collect::<Vec<_>>())
    })?;
    linked.state.pushed.extend(updated);
    Ok(())
}

/// The sync's import, which pairs each issue with its task, with the
/// board's events kept quiet and one `board.reset` after.
fn pair(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
) -> Result<integrate::engine::Summary, RpcError> {
    let id = project.id.clone();
    let quiet = move |e: &kernel::events::Event| {
        e.data.get("project").and_then(serde_json::Value::as_str) == Some(id.as_str())
    };
    let summary = ctx
        .kernel
        .quietly(quiet, || import_with(board, ctx, project, linked, remote))?;
    importing::reset(ctx.kernel, &project.id)?;
    Ok(summary)
}

/// What an import would bring, reading Linear and changing nothing.
pub fn dry_import(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &Linked,
    ws: &dyn Workspace,
) -> Result<Imported, RpcError> {
    let export = ws.export().map_err(|e| crate::methods::sync::failed(&e))?;
    let elsewhere = have::elsewhere(board, ctx, linked);
    let planned = plan::plan(&export, &have(board, ctx, project, elsewhere)?);
    Ok(Imported {
        dry_run: true,
        remaining: planned.steps.len(),
        counts: planned.counts,
        documents: planned.documents,
        skipped: planned.skipped,
        truncated: export.truncated,
        others_initiatives: export.others_initiatives,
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
) -> ContainerSummary {
    let model = match status_model(std::path::Path::new(&project.path)) {
        Ok(m) => m,
        Err(e) => {
            return ContainerSummary {
                errors: vec![format!("projects and milestones: {}", e.message)],
                ..ContainerSummary::default()
            };
        }
    };
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
        elsewhere: crate::methods::sync::local::links_elsewhere(board, ctx, linked),
    };
    let mut made = Containers {
        local: &mut local,
        workspace: ws,
        state: &mut linked.state,
        now_ms: kernel::now_ms(),
        people: &linked.settings.mapping.people,
    }
    .run(true);
    for e in &mut made.errors {
        if !e.starts_with("containers") {
            *e = format!("projects and milestones: {e}");
        }
    }
    made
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
