//! The glue between the method handlers and a project's sequencer: who is
//! acting, minting ids, turning refusals into errors, and re-emitting the
//! rules' events into the kernel's log.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use home::model::Fields;
use home::rules::RECORD_KINDS;
use home::{Ack, Command, FieldState, HomeEvent, Refusal};
use kernel::Write;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::types::{
    ClaimGrantedEvent, ClaimReleasedEvent, TaskAppendedEvent, TaskFieldsEvent, TaskRemovedEvent,
    TaskView, view,
};
use crate::homes::{Homes, Log};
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
        Refusal::Overlap { holder, paths } => RpcError::conflict(format!(
            "task {} (held by `{}`) declares paths you would write: {}",
            holder.task,
            holder.holder,
            paths.join(", ")
        ))
        .hint("Narrow `writes`, or wait for that claim to end."),
        Refusal::NotHolder => RpcError::conflict("only the holder can release a claim"),
        Refusal::SyncHeld { syncer } => RpcError::conflict(match syncer {
            Some(s) => format!("core `{}` syncs this project (named by {})", s.core, s.by),
            None => "no core syncs this project".to_owned(),
        })
        .hint("Name the core that syncs now as `from` to take over from it."),
        Refusal::UnknownRecordKind { kind } => RpcError::invalid_params(format!(
            "`{kind}` is not a record kind; use one of: {}",
            RECORD_KINDS.join(", ")
        )),
    }
}

/// Re-emit a project's events into the kernel's log.
pub fn emit(
    w: &mut Write<'_>,
    project: &str,
    events: Vec<HomeEvent>,
    state: &home::Board,
) -> Result<(), RpcError> {
    let p = project.to_owned();
    for event in events {
        match event {
            HomeEvent::Created {
                id,
                rev,
                actor,
                fields,
            } => w.emit(
                "task.created",
                &TaskFieldsEvent {
                    project: p.clone(),
                    id,
                    rev,
                    actor,
                    fields,
                },
            )?,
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
            HomeEvent::ClaimGranted { claim } => w.emit(
                "claim.granted",
                &ClaimGrantedEvent {
                    project: p.clone(),
                    claim,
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
            HomeEvent::Doc { event } => {
                crate::methods::doc::emit(w, project, vec![event], &state.docs)?;
                0
            }
            HomeEvent::SyncerChanged { syncer, rev } => w.emit(
                "sync.role",
                &crate::methods::sync::RoleEvent {
                    project: p.clone(),
                    syncer,
                    rev,
                },
            )?,
            HomeEvent::Memory { event } => {
                crate::methods::memory::emit(w, Some(project), vec![event], &state.memory)?;
                0
            }
        };
    }
    Ok(())
}

/// The shared state the handlers need.
#[derive(Debug, Clone)]
pub struct Board {
    pub homes: Arc<Homes>,
}

impl Board {
    pub fn project(ctx: &Ctx<'_>, key: &str) -> Result<Project, RpcError> {
        ctx.kernel.read(|conn| project::resolve(conn, key))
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
        self.submit_as(
            ctx,
            project,
            cid,
            &crate::methods::caller::principal(ctx),
            command,
        )
    }

    /// The same, as a given actor (an import acts as `import`).
    pub fn submit_as(
        &self,
        ctx: &Ctx<'_>,
        project: &Project,
        cid: &str,
        actor: &str,
        command: &Command,
    ) -> Result<Ack, RpcError> {
        ctx.kernel.write(|w| {
            self.homes.with(&project.id, |log| {
                let out = log.submit(cid, actor, kernel::now_ms(), command)?;
                emit(w, &project.id, out.events, log.state())?;
                Ok(out.ack)
            })
        })
    }

    pub fn read<T>(
        &self,
        project: &Project,
        f: impl FnOnce(&Log) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        self.homes.with(&project.id, |log| f(log))
    }

    pub fn task(&self, project: &Project, id: &str) -> Result<TaskView, RpcError> {
        self.read(project, |log| {
            let task = log
                .state()
                .live(id)
                .ok_or_else(|| refused(Refusal::UnknownTask { id: id.to_owned() }))?;
            Ok(view(&project.id, id, task, true))
        })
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
