//! Keeping an unsealed project in step with its home core: pulling its
//! log, following its home when it moves, and sending the outbox.

use home::{Ack, Command};
use kernel::Kernel;
use kernel::rpc::RpcError;
use link::{Queued, refusal_note};
use sequence::{Entry, Snapshot};
use serde_json::{Value, json};

use super::batch::Outgoing;
use super::pipe::Pipe;
use super::worker::{BoardReset, LinkRefused};
use super::{Links, batch, outbox};
use crate::homes::Homes;
use crate::methods::task::board::emit;

/// After a pull: if the log says the project's home moved, follow it. To
/// this core, it becomes home here; to another core this one can reach,
/// the project links there. Returns whether the registration changed.
pub fn follow_home(
    links: &Links,
    kernel: &Kernel,
    homes: &Homes,
    local: &str,
) -> Result<bool, RpcError> {
    let Some(moved) = homes.with(local, |log| Ok(log.state().home.clone()))? else {
        return Ok(false);
    };
    kernel.write(|w| {
        let me = crate::methods::machine::machine_id(w.conn())?;
        let current: (Option<String>, Option<String>) = w.conn().query_row(
            "SELECT home_machine, home_project FROM projects WHERE id = ?1",
            [local],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let next = if moved.machine == me {
            (None, None)
        } else {
            match links.machine_with_id(&moved.machine) {
                Some(name) => (Some(name), Some(moved.project.clone())),
                None => return Ok(false),
            }
        };
        if next == current {
            return Ok(false);
        }
        w.conn().execute(
            "UPDATE projects SET home_machine = ?1, home_project = ?2 WHERE id = ?3",
            (&next.0, &next.1, local),
        )?;
        w.emit(
            "board.reset",
            &BoardReset {
                project: local.to_owned(),
            },
        )?;
        Ok(true)
    })
}

pub fn reset(kernel: &Kernel, project: &str) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.emit(
            "board.reset",
            &BoardReset {
                project: project.to_owned(),
            },
        )?;
        Ok(())
    })
}

/// Bring a project's replica up to its home's log.
pub async fn pull(
    kernel: &Kernel,
    homes: &Homes,
    pipe: &mut Pipe,
    local: &str,
    remote: &str,
) -> Result<(), RpcError> {
    loop {
        let after = homes.with(local, |log| Ok(log.last()))?;
        let answer = pipe
            .call("link.hello", json!({ "project": remote, "after": after }))
            .await?;
        if let Some(snapshot) = answer.get("snapshot").filter(|s| !s.is_null()) {
            let snapshot: Snapshot = serde_json::from_value(snapshot.clone())
                .map_err(|e| RpcError::internal(format!("snapshot: {e}")))?;
            homes.with(local, |log| log.restore(&snapshot))?;
            reset(kernel, local)?;
            continue;
        }
        let entries: Vec<Entry> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(format!("entries: {e}")))?;
        if entries.is_empty() {
            return Ok(());
        }
        kernel.write(|w| {
            let quiet = outbox::pending(w.conn(), local)?.is_empty();
            let events = homes.with(local, |log| {
                let mut events = Vec::new();
                for entry in &entries {
                    events.extend(log.append(entry)?.events);
                }
                Ok(events)
            })?;
            // With nothing queued here, the replica is the view: its events
            // describe exactly what changed. Otherwise the view moved in a
            // way only a fresh snapshot shows.
            if quiet {
                homes.with(local, |log| {
                    emit(w, local, events, log.state(), homes.device())
                })
            } else {
                w.emit(
                    "board.reset",
                    &BoardReset {
                        project: local.to_owned(),
                    },
                )?;
                Ok(())
            }
        })?;
        if answer["more"] != true {
            return Ok(());
        }
    }
}

/// Send the outbox in order. Returns whether anything was sent.
pub async fn flush(
    kernel: &Kernel,
    pipe: &mut Pipe,
    local: &str,
    remote: &str,
) -> Result<bool, RpcError> {
    let queued = kernel.read(|conn| outbox::pending(conn, local))?;
    let sent = !queued.is_empty();
    let mut outgoing = Outgoing::new(batch::PLAIN, &queued);
    let build = |q: &Queued| {
        let command =
            serde_json::to_value(&q.command).map_err(|e| RpcError::internal(e.to_string()))?;
        Ok(json!({ "project": remote, "cid": q.cid, "actor": q.actor, "command": command }))
    };
    while let Some((answered, failed)) = outgoing.send(pipe, build).await? {
        let mut settled = Vec::new();
        for ((seq, q), answer) in answered {
            let ack: Ack = serde_json::from_value(answer["ack"].clone())
                .map_err(|e| RpcError::internal(format!("ack: {e}")))?;
            if let Ack::Refused(refusal) = &ack {
                settle(kernel, &mut settled)?;
                refused(kernel, pipe, local, remote, q, refusal).await?;
            }
            settled.push(*seq);
        }
        settle(kernel, &mut settled)?;
        if let Some(err) = failed {
            return Err(err);
        }
    }
    Ok(sent)
}

/// Drop the changes the home has answered, in one write.
fn settle(kernel: &Kernel, answered: &mut Vec<i64>) -> Result<(), RpcError> {
    if answered.is_empty() {
        return Ok(());
    }
    kernel.write(|w| {
        answered
            .drain(..)
            .try_for_each(|seq| outbox::done(w.conn(), seq))
    })
}

/// A queued change the home refused: tell the person, and leave a note on
/// the task naming what won. Nothing else is undone.
async fn refused(
    kernel: &Kernel,
    pipe: &mut Pipe,
    local: &str,
    remote: &str,
    q: &Queued,
    refusal: &home::Refusal,
) -> Result<(), RpcError> {
    let note = refusal_note(q, refusal);
    let task = link::task_of(&q.command).to_owned();
    kernel.write(|w| {
        w.emit(
            "link.refused",
            &LinkRefused {
                project: local.to_owned(),
                task: task.clone(),
                cid: q.cid.clone(),
                note: note.clone(),
            },
        )?;
        Ok(())
    })?;
    if batch::leaves_note(refusal) {
        let comment = Command::Append {
            id: task,
            kind: "comment".into(),
            entry: Value::from(note),
        };
        let command =
            serde_json::to_value(&comment).map_err(|e| RpcError::internal(e.to_string()))?;
        let params = json!({ "project": remote, "cid": format!("note:{}", q.cid), "actor": "system:link", "command": command });
        pipe.call("link.submit", params).await?;
    }
    Ok(())
}
