//! The glue between the method handlers and a project's sequencer: who is
//! acting, minting ids, turning refusals into errors, and re-emitting the
//! rules' events into the kernel's log.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use home::model::Fields;
use home::rules::RECORD_KINDS;
use home::{Ack, Command, FieldState, HomeEvent, Refusal};
use kernel::Write;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use link::{Queued, local_view};
use rusqlite::Connection;
use serde_json::Value;

use super::types::{
    ClaimGrantedEvent, ClaimReleasedEvent, HomeMovedEvent, TaskAppendedEvent, TaskFieldsEvent,
    TaskRemovedEvent, TaskView, view,
};
use crate::homes::Homes;
use crate::links::Links;
use crate::links::outbox;
use crate::links::worker::BoardReset;
use crate::methods::caller::Reach;
use crate::methods::project::{self, Project};

/// Eight random hex digits, from the standard library's seeded hasher.
pub fn random_hex() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::hash::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_i64(kernel::now_ms());
    format!("{:08x}", hasher.finish() & 0xffff_ffff)
}

pub fn cid_or_new(cid: Option<String>) -> String {
    cid.unwrap_or_else(|| format!("c-{}{}", random_hex(), random_hex()))
}

/// A refusal as the caller sees it.
pub fn refused(refusal: Refusal) -> RpcError {
    match refusal {
        Refusal::UnknownTask { id } => {
            RpcError::not_found(format!("no task `{id}`")).hint("Run `dispatch-core task list`.")
        }
        Refusal::Stale { stale } => {
            let won: Vec<String> = stale
                .iter()
                .map(|(k, f)| format!("{k} = {} (by {}, rev {})", f.value, f.actor, f.rev))
                .collect();
            RpcError::conflict(format!(
                "every field changed since you read it: {}",
                won.join("; ")
            ))
            .hint("Read the task again and decide.")
        }
        Refusal::Held { holder } => RpcError::conflict(format!(
            "`{}` already holds task {}",
            holder.holder, holder.task
        ))
        .hint("Wait for it to be released, or pick other work."),
        // Retired: only an ack stored by an older build carries it.
        Refusal::Overlap { holder, paths } => RpcError::conflict(format!(
            "an older core refused this claim: task {} (held by `{}`) declares paths you would \
             write: {}",
            holder.task,
            holder.holder,
            paths.join(", ")
        ))
        .hint("Claim again: overlapping paths no longer refuse a claim."),
        Refusal::NotHolder => RpcError::conflict("only the holder can release a claim"),
        Refusal::NotLead { lead } => RpcError::conflict(match lead {
            Some(l) => format!("core `{}` leads this project, not this one", l.core),
            None => "no core leads this project".to_owned(),
        })
        .hint("Only the lead's Overseer acts for everyone; ask its operator."),
        Refusal::SyncHeld { syncer } => RpcError::conflict(match syncer {
            Some(s) => format!("core `{}` syncs this project (named by {})", s.core, s.by),
            None => "no core syncs this project".to_owned(),
        })
        .hint("Name the core that syncs now as `from` to take over from it."),
        Refusal::BadSession { reason } => RpcError::invalid_params(reason),
        Refusal::BadMail { reason } => RpcError::conflict(reason),
        Refusal::UnknownRecordKind { kind } => RpcError::invalid_params(format!(
            "`{kind}` is not a record kind; use one of: {}",
            RECORD_KINDS.join(", ")
        )),
        Refusal::UnknownCollection { kind } => {
            let names: Vec<&str> = home::collection::kinds().map(|k| k.name).collect();
            RpcError::invalid_params(format!(
                "no collection `{kind}`; use one of: {}",
                names.join(", ")
            ))
        }
        Refusal::Collection {
            kind,
            id,
            cause,
            reason,
        } => {
            let message = format!("{kind} `{id}`: {reason}");
            match cause {
                home::collection::Why::Invalid => RpcError::invalid_params(message),
                home::collection::Why::NotFound => RpcError::not_found(message),
                home::collection::Why::Conflict => RpcError::conflict(message),
            }
        }
    }
}

/// Re-emit an event that moves a role (home, lead, syncer) to another core.
fn emit_role(w: &mut Write<'_>, project: &str, event: HomeEvent) -> Result<u64, RpcError> {
    let project = project.to_owned();
    match event {
        HomeEvent::HomeMoved { home, rev } => {
            w.emit("home.moved", &HomeMovedEvent { project, home, rev })
        }
        HomeEvent::LeadChanged { lead, rev } => w.emit(
            "lead.changed",
            &crate::methods::overseer::LeadEvent { project, lead, rev },
        ),
        HomeEvent::SyncerChanged { syncer, rev } => w.emit(
            "sync.role",
            &crate::methods::sync::RoleEvent {
                project,
                syncer,
                rev,
            },
        ),
        _ => Ok(0),
    }
}

/// Re-emit a project's events into the kernel's log. `device` is this
/// core's key device, which tells its own published sessions from
/// teammates'.
pub fn emit(
    w: &mut Write<'_>,
    project: &str,
    events: Vec<HomeEvent>,
    state: &home::Board,
    device: Option<&str>,
) -> Result<(), RpcError> {
    let p = project.to_owned();
    for event in events {
        match event {
            HomeEvent::Created {
                id,
                rev,
                actor,
                fields,
            } => {
                let created = created(w.conn(), &p, id, rev, actor, fields);
                w.emit("task.created", &created)?
            }
            HomeEvent::Changed {
                id,
                rev,
                actor,
                fields,
            } => w.emit(
                "task.changed",
                &TaskFieldsEvent {
                    project: p.clone(),
                    id,
                    rev,
                    actor,
                    key: None,
                    fields,
                },
            )?,
            HomeEvent::Appended { id, record } => w.emit(
                "task.appended",
                &TaskAppendedEvent {
                    project: p.clone(),
                    id,
                    record,
                },
            )?,
            HomeEvent::Removed { id, rev } => w.emit(
                "task.removed",
                &TaskRemovedEvent {
                    project: p.clone(),
                    id,
                    rev,
                },
            )?,
            HomeEvent::ClaimGranted { claim, overlaps } => w.emit(
                "claim.granted",
                &ClaimGrantedEvent {
                    project: p.clone(),
                    claim,
                    overlaps,
                },
            )?,
            HomeEvent::ClaimReleased {
                task,
                holder,
                reason,
                rev,
            } => w.emit(
                "claim.released",
                &ClaimReleasedEvent {
                    project: p.clone(),
                    task,
                    holder,
                    reason,
                    rev,
                },
            )?,
            event @ (HomeEvent::HomeMoved { .. }
            | HomeEvent::LeadChanged { .. }
            | HomeEvent::SyncerChanged { .. }) => emit_role(w, &p, event)?,
            HomeEvent::Doc { event } => {
                crate::methods::doc::emit(w, project, vec![event], &state.docs)?;
                0
            }
            HomeEvent::Memory { event } => {
                crate::methods::memory::emit(w, Some(project), vec![event], &state.memory)?;
                0
            }
            HomeEvent::Session { key, .. } => {
                crate::links::teammates::emit(w, project, &key, state.sessions.get(&key), device)?
            }
            // Delivered by the sealed line as it applies, never from here.
            HomeEvent::Mail { .. } | HomeEvent::MailRefused { .. } => 0,
            HomeEvent::Collection { kind, id, item } => w.emit(
                "collection.changed",
                &crate::methods::collection::CollectionItem {
                    project: p.clone(),
                    kind,
                    id,
                    item,
                },
            )?,
        };
    }
    Ok(())
}

/// The shared state the handlers need.
#[derive(Debug, Clone)]
pub struct Board {
    pub homes: Arc<Homes>,
    pub links: Arc<Links>,
    pub sessions: Arc<sessions::Sessions>,
}

impl Board {
    /// The project `key` names, if the caller may change it.
    pub fn project(ctx: &Ctx<'_>, key: &str) -> Result<Project, RpcError> {
        Self::reach(ctx, key, Reach::Write)
    }

    /// The project `key` names, if the caller may read it. Only methods
    /// that change nothing use this: it lets the Overseer's session in.
    pub fn project_to_read(ctx: &Ctx<'_>, key: &str) -> Result<Project, RpcError> {
        Self::reach(ctx, key, Reach::Read)
    }

    fn reach(ctx: &Ctx<'_>, key: &str, reach: Reach) -> Result<Project, RpcError> {
        ctx.kernel.read(|conn| {
            let project = project::resolve(conn, key)?;
            crate::methods::caller::check_project(ctx, conn, &project, reach)?;
            Ok(project)
        })
    }

    /// Submit one command and re-emit its events, under the kernel's lock so
    /// the kernel's event order matches the board's.
    pub fn submit(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        cid: &str,
        command: &Command,
    ) -> Result<Ack, RpcError> {
        let actor = self.actor(ctx)?;
        self.submit_as(ctx, project, cid, &actor, command)
    }

    /// The same, as a given actor (an import acts as `import`). A project
    /// whose home is another machine gets the change queued for its home,
    /// after checking it against what this machine shows.
    pub fn submit_as(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        cid: &str,
        actor: &str,
        command: &Command,
    ) -> Result<Ack, RpcError> {
        if let Some(home) = &project.home {
            return self.queue(ctx, project, &home.machine, cid, actor, command);
        }
        ctx.kernel.write(|w| {
            self.homes.with(&project.id, |log| {
                let out = log.submit(cid, actor, kernel::now_ms(), command)?;
                emit(w, &project.id, out.events, log.state(), self.homes.device())?;
                Ok(out.ack)
            })
        })
    }

    /// Queue a change to a linked project. The local view answers at once;
    /// a change it already refuses is refused here and never queued.
    fn queue(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        machine: &str,
        cid: &str,
        actor: &str,
        command: &Command,
    ) -> Result<Ack, RpcError> {
        let queued = Queued {
            cid: cid.to_owned(),
            actor: actor.to_owned(),
            at_ms: kernel::now_ms(),
            command: command.clone(),
        };
        let ack = ctx.kernel.write(|w| {
            let newer: Option<u32> = w.conn().query_row(
                "SELECT newer_rules FROM projects WHERE id = ?1",
                [&project.id],
                |r| r.get(0),
            )?;
            // Updated since the line said so: writing is fine again.
            if let Some(rules) = newer.filter(|r| *r > <home::HomeRules as sequence::Rules>::VERSION) {
                return Err(RpcError::new(
                    kernel::rpc::ErrorKind::Incompatible,
                    format!("this project has changes made with rules version {rules}; this core reads them but cannot write"),
                )
                .hint("Update dispatch-core."));
            }
            let mut outbox = outbox::queued(w.conn(), &project.id)?;
            let repeated = outbox.iter().any(|q| q.cid == cid);
            if !repeated {
                outbox.push(queued.clone());
            }
            let (state, head) = self
                .homes
                .with(&project.id, |log| Ok((log.state().clone(), log.head())))?;
            let view = local_view(&state, head, &outbox);
            // A doc or memory change is answered in its own words: which
            // entry it made, or why not. One that changes nothing here is
            // not sent.
            let own = view
                .answer(cid)
                .filter(|a| matches!(a.ack, Ack::Doc(_) | Ack::Memory(_)));
            if let Some(answer) = own
                && (repeated || !answer.changed)
            {
                return Ok(answer.ack.clone());
            }
            if repeated {
                return Ok(Ack::Applied {
                    seq: 0,
                    renamed: None,
                    stale: BTreeMap::new(),
                });
            }
            if let Some((_, refusal)) = view.doomed.iter().find(|(c, _)| c == cid) {
                return Ok(Ack::Refused(refusal.clone()));
            }
            outbox::queue(w.conn(), &project.id, &queued)?;
            w.emit(
                "board.reset",
                &BoardReset {
                    project: project.id.clone(),
                },
            )?;
            Ok(own.map_or_else(
                || Ack::Applied {
                    seq: head,
                    renamed: None,
                    stale: BTreeMap::new(),
                },
                |a| a.ack.clone(),
            ))
        })?;
        self.links.poke(machine);
        Ok(ack)
    }

    /// Read a project's log as this machine holds it (for a linked project,
    /// the home's state without changes still queued here).
    pub fn read_replica<T>(
        &self,
        project: &Project,
        f: impl FnOnce(&crate::homes::Log) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        self.homes.with(&project.id, |log| f(log))
    }

    /// Read a project's board as this machine shows it, changes still queued
    /// here included.
    pub fn look<T>(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        f: impl FnOnce(&home::Board) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        ctx.kernel
            .read(|conn| self.read(conn, project, |board, _| f(board)))
    }

    /// Read a project's board as this machine shows it, with the tasks that
    /// carry unsynced changes. `conn` is the machine database (the outbox).
    pub fn read<T>(
        &self,
        conn: &Connection,
        project: &Project,
        f: impl FnOnce(&home::Board, &BTreeSet<String>) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        if project.home.is_none() {
            return self
                .homes
                .with(&project.id, |log| f(log.state(), &BTreeSet::new()));
        }
        let outbox = outbox::queued(conn, &project.id)?;
        self.homes.with(&project.id, |log| {
            if outbox.is_empty() {
                return f(log.state(), &BTreeSet::new());
            }
            let view = local_view(log.state(), log.head(), &outbox);
            f(&view.board, &view.pending)
        })
    }

    /// A task as the API shows it. A task that moved to another project is
    /// followed there, so its old id and key still open it.
    pub fn task(&self, ctx: &Ctx<'_>, project: &Project, id: &str) -> Result<TaskView, RpcError> {
        let id = &self.resolve(ctx, project, id)?;
        let key = super::keys::project_key(project)?;
        let model = crate::homes::status_model(std::path::Path::new(&project.path))?;
        let found = ctx.kernel.read(|conn| {
            self.read(conn, project, |board, pending| {
                if let Some(task) = board.live(id) {
                    let shown = view(&project.id, &key, id, task, true, pending.contains(id));
                    return Ok(Ok(shown.related(board, &model)));
                }
                home::rules::moves::moved(board, &key, id)
                    .map(|to| Err(to.clone()))
                    .ok_or_else(|| refused(Refusal::UnknownTask { id: id.to_owned() }))
            })
        })?;
        match found {
            Ok(shown) => Ok(shown),
            Err(to) if to.project != project.id => {
                let there = Self::project_to_read(ctx, &to.project)?;
                self.task(ctx, &there, &to.id)
            }
            Err(_) => Err(refused(Refusal::UnknownTask { id: id.to_owned() })),
        }
    }
}

pub fn applied(ack: Ack) -> Result<(Option<String>, BTreeMap<String, FieldState>), RpcError> {
    match ack {
        Ack::Applied { renamed, stale, .. } => Ok((renamed, stale)),
        Ack::Refused(refusal) => Err(refused(refusal)),
        Ack::Doc(_) | Ack::Memory(_) => Err(RpcError::internal(
            "a task command was answered as a doc or memory command",
        )),
    }
}

pub fn put(fields: &mut Fields, name: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        fields.insert(name.to_owned(), value.into());
    }
}

/// A `task.created` event with the task's key, so live views show `DIS-123`
/// without a refetch.
fn created(
    conn: &Connection,
    project: &str,
    id: String,
    rev: u64,
    actor: String,
    fields: Fields,
) -> TaskFieldsEvent {
    let key = fields.get("number").and_then(Value::as_u64).and_then(|n| {
        let project = crate::methods::project::resolve(conn, project).ok()?;
        let prefix = super::keys::project_key(&project).ok()?;
        Some(home::model::keys::format_key(&prefix, n))
    });
    TaskFieldsEvent {
        project: project.to_owned(),
        id,
        rev,
        actor,
        key,
        fields,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub fn refusals_become_errors_with_hints() {
        assert_eq!(
            refused(Refusal::UnknownTask { id: "t-1".into() }).kind,
            kernel::rpc::ErrorKind::NotFound
        );
        assert_eq!(
            refused(Refusal::NotHolder).kind,
            kernel::rpc::ErrorKind::Conflict
        );
    }
}
