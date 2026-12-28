//! Keeping a sealed project in step with its blind home.
//!
//! The home lines up sealed bytes; this device opens each one (checking the
//! sender was on the device list for its epoch), applies it with the same
//! rules as every other device, and seals its own queued changes under the
//! current epoch's key. It learns whether its own change was refused by
//! applying it, like everyone else, not from the home.

use home::{Ack, Command, HomeRules};
use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use keys::device::DeviceKeys;
use keys::envelope::{Envelope, open_key};
use keys::roster::Roster;
use keys::seal::{Header, Sealed, TeamKey, open, seal};
use link::{Queued, refusal_note};
use sequence::{Entry, Rules, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::batch::{self, Outgoing};
use super::covered::{self, Answer, Covered, Sealing};
use super::outbox;
use super::pipe::Pipe;
use super::roster::roster;
use super::worker::{BoardReset, LinkRefused};
use crate::homes::Homes;
use crate::methods::task::board::emit;
use crate::team::store::Secrets;

/// Entries between two sealed snapshots a device uploads.
const SNAPSHOT_EVERY: u64 = 200;

/// What a sealed change carries inside.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    pub cid: String,
    pub actor: String,
    /// The oldest rules version that can apply it (`Command::rules`): a
    /// core with older rules stops there and asks to be updated.
    pub rules: u32,
    pub command: Value,
}

/// A sealed project, as the worker needs it.
#[derive(Debug, Clone)]
pub struct SealedProject {
    pub local: String,
    pub remote: String,
    pub team: String,
}

fn refused(message: impl Into<String>) -> RpcError {
    RpcError::conflict(message)
}

fn key_err(e: &keys::KeyError) -> RpcError {
    refused(format!("a sealed change did not open: {e}"))
}

/// An epoch's key: held here, or opened from an envelope a member signed.
pub async fn key(
    pipe: &mut Pipe,
    secrets: &Secrets,
    me: &DeviceKeys,
    list: &Roster,
    epoch: u32,
) -> Result<TeamKey, RpcError> {
    if let Some(key) = secrets.team_key(&list.team, epoch)? {
        return Ok(key);
    }
    let answer = pipe
        .call(
            "team.envelopes",
            json!({ "team": list.team, "device": me.id() }),
        )
        .await?;
    let envelopes: Vec<Envelope> = serde_json::from_value(answer["entries"].clone())
        .map_err(|e| RpcError::internal(format!("envelopes: {e}")))?;
    for env in envelopes.iter().filter(|e| e.epoch == epoch) {
        let Some(signer) = list.device(&env.by) else {
            continue;
        };
        if let Ok(key) = open_key(env, me, signer) {
            secrets.put_team_key(&list.team, epoch, &key)?;
            return Ok(key);
        }
    }
    Err(refused(format!(
        "this device holds no key for epoch {epoch} of team {}",
        list.team
    )))
}

/// Open one sealed value lined up at `at_ms`, checking it belongs to this
/// project and its sender was a member under its epoch at that time.
async fn open_sealed(
    pipe: &mut Pipe,
    secrets: &Secrets,
    me: &DeviceKeys,
    list: &Roster,
    project: &SealedProject,
    sealed: &Sealed,
    at_ms: i64,
) -> Result<Vec<u8>, RpcError> {
    let header = &sealed.header;
    if header.team != project.team || header.project != project.remote {
        return Err(refused(
            "a sealed change belongs to another team or project",
        ));
    }
    let sender = list
        .sender(&header.device, header.epoch, at_ms)
        .cloned()
        .ok_or_else(|| {
            refused("a sealed change is from a device that was not a member under its epoch then")
        })?;
    let key = key(pipe, secrets, me, list, header.epoch).await?;
    open(&key, sealed, &sender).map_err(|e| key_err(&e))
}

/// Pull the home's sealed entries into the replica.
pub async fn pull(
    kernel: &Kernel,
    homes: &Homes,
    secrets: &Secrets,
    pipe: &mut Pipe,
    project: &SealedProject,
    list: &Roster,
) -> Result<(), RpcError> {
    let me = secrets.device()?;
    loop {
        let after = homes.with(&project.local, |log| Ok(log.last()))?;
        let answer = pipe
            .call(
                "sealed.hello",
                json!({ "project": project.remote, "after": after }),
            )
            .await?;
        if let Some(snapshot) = answer.get("value").filter(|v| !v.is_null()) {
            let sealed: Sealed = serde_json::from_value(snapshot["sealed"].clone())
                .map_err(|e| RpcError::internal(format!("snapshot: {e}")))?;
            let reported = snapshot["n"].as_u64().unwrap_or(u64::MAX);
            let stored_ms = snapshot["atMs"].as_i64().unwrap_or(i64::MAX);
            // A snapshot is for the position the home says, and its sender
            // was a member under its epoch when the home stored it.
            if sealed.header.outer != format!("snapshot-{reported}") {
                return Err(refused(
                    "a sealed snapshot is not for the position the home reports",
                ));
            }
            let plain = open_sealed(pipe, secrets, &me, list, project, &sealed, stored_ms).await?;
            let Sealing {
                snapshot: snap,
                covered,
            } = serde_json::from_slice(&plain)
                .map_err(|e| RpcError::internal(format!("snapshot: {e}")))?;
            if snap.n != reported {
                return Err(refused(
                    "a sealed snapshot's position does not match the home's",
                ));
            }
            if snap.n > after || after == 0 {
                restore(kernel, homes, &project.local, &snap, &covered)?;
            }
        }
        let entries: Vec<Entry> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(format!("entries: {e}")))?;
        let held_to = homes.with(&project.local, |log| Ok(log.last()))?;
        let entries: Vec<Entry> = entries.into_iter().filter(|e| e.n > held_to).collect();
        if entries.is_empty() {
            return Ok(());
        }
        for entry in entries {
            let (opened, from) = match clear_fact(&entry) {
                Some(kept) => (kept, None),
                None => (
                    open_entry(pipe, secrets, &me, list, project, kernel, &entry).await?,
                    entry.command["header"]["device"]
                        .as_str()
                        .map(str::to_owned),
                ),
            };
            apply(kernel, homes, &project.local, &opened)?;
            if let Some(device) = from {
                kernel.write(|w| {
                    Ok(crate::team::members::saw(
                        w.conn(),
                        &project.team,
                        &device,
                        entry.at_ms,
                    )?)
                })?;
            }
            if entry.n.is_multiple_of(SNAPSHOT_EVERY) {
                upload_snapshot(kernel, homes, secrets, pipe, project, list, &me).await?;
            }
        }
    }
}

/// Put a snapshot in place of the log, and end the queued changes it shows.
/// Those the rules refused stay queued until [`settle`] tells the person.
fn restore(
    kernel: &Kernel,
    homes: &Homes,
    local: &str,
    snapshot: &Snapshot,
    covered: &[Covered],
) -> Result<(), RpcError> {
    kernel.write(|w| {
        // The log is about to lose the entries that said what was applied.
        homes.with(local, |log| covered::keep(w.conn(), local, log, covered))?;
        for (seq, q) in outbox::pending(w.conn(), local)? {
            if covered::answer(w.conn(), local, &q.cid)? == Some(Answer::Applied) {
                outbox::done(w.conn(), seq)?;
            }
        }
        homes.with(local, |log| log.restore(snapshot))?;
        w.emit(
            "board.reset",
            &BoardReset {
                project: local.to_owned(),
            },
        )
        .map(|_| ())
    })
}

/// An inert entry holding position `entry.n`: a `Clear` that changes
/// nothing, under an id (`clear:<n>`) and actor (`server`) made here, never
/// the home's, so it can neither settle a device's change nor name a member.
fn inert(entry: &Entry, fact: Value) -> Entry {
    Entry {
        n: entry.n,
        cid: format!("{}{}", outbox::CLEAR_CID, entry.n),
        at_ms: entry.at_ms,
        actor: "server".into(),
        command: serde_json::to_value(Command::Clear { fact }).unwrap_or(Value::Null),
    }
}

/// A fact the server wrote in the clear (`{"clear": …}`) rather than a
/// sealed change: kept in its place as an inert entry, never opened.
fn clear_fact(entry: &Entry) -> Option<Entry> {
    let fact = entry.command.as_object()?.get("clear")?;
    Some(inert(entry, fact.clone()))
}

/// Open one sealed entry into the change it carries.
async fn open_entry(
    pipe: &mut Pipe,
    secrets: &Secrets,
    me: &DeviceKeys,
    list: &Roster,
    project: &SealedProject,
    kernel: &Kernel,
    entry: &Entry,
) -> Result<Entry, RpcError> {
    let sealed: Sealed = serde_json::from_value(entry.command.clone())
        .map_err(|e| RpcError::internal(format!("entry: {e}")))?;
    let plain = open_sealed(pipe, secrets, me, list, project, &sealed, entry.at_ms).await?;
    let payload: Payload =
        serde_json::from_slice(&plain).map_err(|e| RpcError::internal(format!("payload: {e}")))?;
    if payload.rules > HomeRules::VERSION {
        mark_newer(kernel, &project.local, payload.rules)?;
        return Err(RpcError::new(
            ErrorKind::Incompatible,
            "this project has changes from newer rules",
        ));
    }
    // Only a server's clear entry is a `Clear`, under a `clear:` id; a
    // sealed change claiming either is kept inert in its place.
    if payload.cid.starts_with(outbox::CLEAR_CID) || payload.command["type"] == "clear" {
        return Ok(inert(entry, Value::Null));
    }
    Ok(Entry {
        n: entry.n,
        cid: payload.cid,
        at_ms: entry.at_ms,
        actor: payload.actor,
        command: stamp_sender(payload.command, &sealed.header.device),
    })
}

/// A session record or a teammate's message names the device it was
/// opened from, whatever the sender wrote: the rules keep each record under
/// that device, so a device can only ever replace or end its own records,
/// and a message is from that device, so no one sends as another.
fn stamp_sender(mut command: Value, device: &str) -> Value {
    if (command["type"] == "session" || command["type"] == "mail")
        && let Some(fields) = command.as_object_mut()
    {
        fields.insert("device".into(), Value::from(device));
    }
    command
}

fn apply(kernel: &Kernel, homes: &Homes, local: &str, entry: &Entry) -> Result<(), RpcError> {
    kernel.write(|w| {
        let quiet = outbox::pending(w.conn(), local)?.is_empty();
        let events = homes.with(local, |log| Ok(log.append(entry)?.events))?;
        deliver_mail(w, homes, local, &events, entry.at_ms)?;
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
    })
}

/// Deliver the teammates' messages among `events` that are for this
/// core's device, in the same write that applies them, so each arrives
/// once with its line position.
fn deliver_mail(
    w: &mut kernel::Write<'_>,
    homes: &Homes,
    local: &str,
    events: &[home::HomeEvent],
    at_ms: i64,
) -> Result<(), RpcError> {
    let (Some(me), Some(operator)) = (homes.device(), homes.operator()) else {
        return Ok(());
    };
    for event in events {
        if let home::HomeEvent::Mail { from, mail, .. } = event {
            homes.with(local, |log| {
                super::mailin::Arrival {
                    project: local,
                    board: log.state(),
                    me,
                    operator,
                    from,
                    mail,
                    at_ms,
                }
                .deliver(w)
            })?;
        }
        if let home::HomeEvent::MailRefused {
            from,
            to_device,
            id,
            ..
        } = event
            && to_device == me
        {
            super::mailin::refused_here(w, local, operator, from, id, at_ms)?;
        }
    }
    Ok(())
}

/// Remember that this project has changes from newer rules: reading goes on,
/// writing is refused until this core is updated.
fn mark_newer(kernel: &Kernel, local: &str, rules: u32) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE projects SET newer_rules = ?1 WHERE id = ?2",
            (rules, local),
        )?;
        Ok(())
    })
}

/// Seal the replica's state and leave it at the home for new devices.
pub async fn upload_snapshot(
    kernel: &Kernel,
    homes: &Homes,
    secrets: &Secrets,
    pipe: &mut Pipe,
    project: &SealedProject,
    list: &Roster,
    me: &DeviceKeys,
) -> Result<(), RpcError> {
    let sealing = kernel.read(|conn| {
        homes.with(&project.local, |log| {
            Ok(Sealing {
                snapshot: log.snapshot()?,
                covered: covered::by(conn, &project.local, log)?,
            })
        })
    })?;
    let n = sealing.snapshot.n;
    let key = key(pipe, secrets, me, list, list.epoch).await?;
    let plain = serde_json::to_vec(&sealing).map_err(|e| RpcError::internal(e.to_string()))?;
    let header = Header {
        team: project.team.clone(),
        project: project.remote.clone(),
        device: me.id(),
        epoch: list.epoch,
        outer: format!("snapshot-{n}"),
    };
    let sealed = seal(&key, header, &plain, me).map_err(|e| key_err(&e))?;
    pipe.call(
        "sealed.putSnapshot",
        json!({ "project": project.remote, "n": n, "sealed": sealed }),
    )
    .await?;
    Ok(())
}

/// Seal a command as this device: the params that line it up at the home.
fn seal_change(
    key: &TeamKey,
    me: &DeviceKeys,
    project: &SealedProject,
    epoch: u32,
    cid: &str,
    actor: &str,
    command: &Command,
) -> Result<Value, RpcError> {
    let payload = Payload {
        cid: cid.to_owned(),
        actor: actor.to_owned(),
        rules: command.rules(),
        command: serde_json::to_value(command).map_err(|e| RpcError::internal(e.to_string()))?,
    };
    let plain = serde_json::to_vec(&payload).map_err(|e| RpcError::internal(e.to_string()))?;
    let header = Header {
        team: project.team.clone(),
        project: project.remote.clone(),
        device: me.id(),
        epoch,
        outer: key.outer_id(cid),
    };
    let sealed = seal(key, header, &plain, me).map_err(|e| key_err(&e))?;
    Ok(json!({ "project": project.remote, "sealed": sealed }))
}

/// Send the outbox, pull, and settle each sent change by what the rules said
/// when this device applied it.
pub async fn sync(
    kernel: &Kernel,
    homes: &Homes,
    secrets: &Secrets,
    pipe: &mut Pipe,
    project: &SealedProject,
) -> Result<(), RpcError> {
    let list = roster(pipe, &project.team).await?;
    let me = secrets.device()?.id();
    kernel.write(|w| {
        crate::team::members::remember(w, &list)?;
        Ok(crate::team::members::saw(
            w.conn(),
            &list.team,
            &me,
            kernel::now_ms(),
        )?)
    })?;
    pull(kernel, homes, secrets, pipe, project, &list).await?;
    let queued = kernel.read(|conn| outbox::pending(conn, &project.local))?;
    if queued.is_empty() {
        return Ok(());
    }
    let me = secrets.device()?;
    let key = key(pipe, secrets, &me, &list, list.epoch).await?;
    let seal = |cid: &str, actor: &str, command: &Command| {
        seal_change(&key, &me, project, list.epoch, cid, actor, command)
    };
    // What an earlier connection sent before it dropped is done, not sent
    // again: a long queue moves on however often the link breaks. A refused
    // one waits, so that its note follows the whole queue.
    let (mut sent, mut unsent) = (Vec::new(), Vec::new());
    for (seq, q) in queued {
        match ruled(kernel, homes, &project.local, &q.cid)? {
            Some(Answer::Applied) => drop(kernel.write(|w| outbox::done(w.conn(), seq))?),
            Some(Answer::Refused(_)) => sent.push((seq, q)),
            None => unsent.push((seq, q)),
        }
    }
    let mut outgoing = Outgoing::new(batch::SEALED, &unsent);
    while let Some((_, failed)) = outgoing
        .send(pipe, |q| seal(&q.cid, &q.actor, &q.command))
        .await?
    {
        if let Some(err) = failed {
            return Err(err);
        }
    }
    sent.append(&mut unsent);
    pull(kernel, homes, secrets, pipe, project, &list).await?;
    settle(kernel, homes, pipe, project, sent, &seal).await?;
    pull(kernel, homes, secrets, pipe, project, &list).await?;
    kernel.write(|w| {
        w.emit(
            "board.reset",
            &BoardReset {
                project: project.local.clone(),
            },
        )
        .map(|_| ())
    })
}

/// What the rules said to a change this device has applied from the line, or
/// that a member's snapshot covered. `None` when it is not lined up yet.
fn ruled(
    kernel: &Kernel,
    homes: &Homes,
    local: &str,
    cid: &str,
) -> Result<Option<Answer>, RpcError> {
    Ok(match homes.with(local, |log| log.ack_of(cid))? {
        Some(Ack::Refused(refusal)) => Some(Answer::Refused(refusal)),
        Some(_) => Some(Answer::Applied),
        None => kernel.read(|c| covered::answer(c, local, cid))?,
    })
}

/// Settle each sent change by what the rules said. One that is not lined up
/// yet stays queued.
async fn settle(
    kernel: &Kernel,
    homes: &Homes,
    pipe: &mut Pipe,
    project: &SealedProject,
    queued: Vec<(i64, Queued)>,
    seal: &impl Fn(&str, &str, &Command) -> Result<Value, RpcError>,
) -> Result<(), RpcError> {
    for (seq, q) in queued {
        let refused = match ruled(kernel, homes, &project.local, &q.cid)? {
            Some(Answer::Refused(refusal)) => Some(refusal),
            Some(Answer::Applied) => None,
            None => continue,
        };
        if let Some(refusal) = &refused {
            let note = refusal_note(&q, refusal);
            let task = link::task_of(&q.command).to_owned();
            kernel.write(|w| {
                w.emit(
                    "link.refused",
                    &LinkRefused {
                        project: project.local.clone(),
                        task: task.clone(),
                        cid: q.cid.clone(),
                        note: note.clone(),
                    },
                )
                .map(|_| ())
            })?;
            if let Command::Mail { mail, .. } = &q.command {
                let why = match refusal {
                    home::Refusal::BadMail { reason } => reason.clone(),
                    _ => note.clone(),
                };
                kernel.write(|w| super::mailin::refused(w, mail, &why))?;
            }
            if !task.is_empty() && batch::leaves_note(refusal) {
                let comment = Command::Append {
                    id: task,
                    kind: "comment".into(),
                    entry: Value::from(note),
                };
                let note = seal(&format!("note:{}", q.cid), "system:link", &comment)?;
                pipe.call("sealed.submit", note).await?;
            }
        }
        kernel.write(|w| outbox::done(w.conn(), seq))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clear_entry_is_kept_unopened_under_an_id_and_actor_made_here() {
        let entry = Entry {
            n: 7,
            cid: "fact-1".into(),
            at_ms: 5,
            actor: "server".into(),
            command: json!({ "clear": { "kind": "device.silent", "devices": ["k1"] } }),
        };
        let kept = clear_fact(&entry).unwrap();
        assert_eq!((kept.n, kept.cid.as_str()), (7, "clear:7"));
        let command: Command = serde_json::from_value(kept.command).unwrap();
        assert_eq!(
            command,
            Command::Clear {
                fact: json!({ "kind": "device.silent", "devices": ["k1"] })
            }
        );
        let sealed = Entry {
            command: json!({ "header": {}, "nonce": "", "ct": "", "sig": "" }),
            ..entry
        };
        assert!(clear_fact(&sealed).is_none());
    }

    #[test]
    fn a_home_written_clear_entry_cannot_settle_a_change_or_touch_the_board() {
        use sequence::Sequencer;
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        let create = Command::Create {
            id: "t-1".into(),
            fields: serde_json::from_value(json!({ "title": "A" })).unwrap(),
        };
        log.submit("c-1", "human:alice", 1, &create).unwrap();
        let before = log.state().clone();
        // The home reuses a pending change's id and names a member.
        let forged = Entry {
            n: 2,
            cid: "c-pending".into(),
            at_ms: 2,
            actor: "human:alice".into(),
            command: json!({ "clear": { "type": "remove", "id": "t-1" } }),
        };
        log.append(&clear_fact(&forged).unwrap()).unwrap();
        assert_eq!(log.ack_of("c-pending").unwrap(), None, "nothing settled");
        assert_eq!(log.state(), &before, "the board is untouched");
        assert_eq!(log.last(), 2);
        log.check_replay().unwrap();
    }

    #[test]
    fn a_session_record_names_the_device_it_was_opened_from() {
        let claimed = json!({ "type": "session", "device": "k-alice",
                              "record": { "machine": "m-a" } });
        let stamped = stamp_sender(claimed, "k-bob");
        assert_eq!(stamped["device"], "k-bob");
        let unsigned = stamp_sender(json!({ "type": "session", "record": {} }), "k-bob");
        assert_eq!(unsigned["device"], "k-bob");
        let other = stamp_sender(json!({ "type": "create", "id": "t-1" }), "k-bob");
        assert!(other.get("device").is_none());
    }
}
