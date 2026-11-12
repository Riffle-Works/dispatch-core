//! The workers: one per machine, keeping its pipe up and its projects in
//! step.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use home::{Ack, Command};
use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use link::{Queued, backoff, refusal_note};
use sequence::{Entry, Snapshot};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::pipe::Pipe;
use super::server::Reach;
use super::{Links, Msg, Status, outbox};
use crate::homes::Homes;
use crate::methods::task::board::emit;

/// How often a quiet link checks its home for news.
const POLL: Duration = Duration::from_secs(1);

/// The event that tells clients to take a fresh snapshot of one project.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardReset {
    pub project: String,
}

/// A queued change the home refused, for the person who made it.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkRefused {
    pub project: String,
    pub task: String,
    pub cid: String,
    pub note: String,
}

/// A running worker: how it reaches its machine, its inbox, its task.
struct Worker {
    reach: Reach,
    tx: mpsc::UnboundedSender<Msg>,
    handle: JoinHandle<()>,
}

/// Start and stop workers as machines come and go, and route messages.
pub async fn supervise(
    links: Arc<Links>,
    kernel: Arc<Kernel>,
    homes: Arc<Homes>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
) {
    let mut workers: BTreeMap<String, Worker> = BTreeMap::new();
    let mut refresh = true;
    loop {
        if refresh {
            let machines = kernel
                .read(|conn| {
                    let mut stmt = conn.prepare("SELECT name, command FROM machines")?;
                    let rows = stmt
                        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                    Ok(rows.collect::<Result<Vec<_>, _>>()?)
                })
                .unwrap_or_default();
            let wanted: BTreeMap<String, Reach> = machines
                .into_iter()
                .filter_map(|(name, cmd)| Some((name, Reach::parse(&cmd)?)))
                .collect();
            links.set_servers(
                wanted
                    .iter()
                    .filter_map(|(name, reach)| match reach {
                        Reach::Server { server } => Some((name.clone(), server.clone())),
                        Reach::Command(_) => None,
                    })
                    .collect(),
            );
            workers.retain(|name, worker| {
                let keep = wanted.get(name) == Some(&worker.reach);
                if !keep {
                    worker.handle.abort();
                }
                keep
            });
            for (name, reach) in wanted {
                if workers.contains_key(&name) {
                    continue;
                }
                let (tx, wrx) = mpsc::unbounded_channel();
                let handle = tokio::spawn(run(
                    links.clone(),
                    kernel.clone(),
                    homes.clone(),
                    name.clone(),
                    reach.clone(),
                    wrx,
                ));
                workers.insert(name, Worker { reach, tx, handle });
            }
            refresh = false;
        }
        let Some(msg) = rx.recv().await else { return };
        match msg {
            Msg::Refresh => refresh = true,
            Msg::Poke(ref machine) | Msg::Call { ref machine, .. } => match workers.get(machine) {
                Some(worker) => {
                    let _ = worker.tx.send(msg);
                }
                None => {
                    if let Msg::Call { reply, machine, .. } = msg {
                        let _ = reply
                            .send(Err(RpcError::not_found(format!("no machine `{machine}`"))
                                .hint("Run `dispatch-core machine list`.")));
                    }
                }
            },
        }
    }
}

fn unavailable(machine: &str, status: &Status) -> RpcError {
    let why = status.error.clone().unwrap_or_else(|| status.state.clone());
    RpcError::new(
        ErrorKind::Unavailable,
        format!("`{machine}` is not reachable: {why}"),
    )
    .hint("Run `dispatch-core machine list`.")
}

/// One machine's worker.
async fn run(
    links: Arc<Links>,
    kernel: Arc<Kernel>,
    homes: Arc<Homes>,
    machine: String,
    reach: Reach,
    mut rx: mpsc::UnboundedReceiver<Msg>,
) {
    let mut attempt: u32 = 0;
    loop {
        links.set_status(&machine, Status::new("connecting", None, attempt));
        let (mut pipe, remote_id) = match open(&links, &reach).await {
            Ok(opened) => opened,
            Err(err) => {
                let status = Status::new("down", Some(err.message), attempt);
                links.set_status(&machine, status.clone());
                let wait = tokio::time::sleep(backoff(attempt));
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        () = &mut wait => break,
                        msg = rx.recv() => match msg {
                            None => return,
                            Some(Msg::Call { reply, .. }) => {
                                let _ = reply.send(Err(unavailable(&machine, &status)));
                            }
                            Some(_) => {}
                        },
                    }
                }
                attempt = attempt.saturating_add(1);
                continue;
            }
        };
        attempt = 0;
        let mut up = Status::new("up", None, 0);
        up.machine_id = remote_id;
        links.set_status(&machine, up);
        let err = serve(&links, &kernel, &homes, &machine, &mut pipe, &mut rx).await;
        links.set_status(&machine, Status::new("down", Some(err.message), 0));
    }
}

/// Open a machine's pipe and ask a core who it is. A server's device token
/// is read here, at each open, and never kept elsewhere. A server is never
/// asked its machine id: it could claim another core's and be routed to.
async fn open(links: &Links, reach: &Reach) -> Result<(Pipe, Option<String>), RpcError> {
    let mut pipe = match reach {
        Reach::Command(argv) => Pipe::open(argv)?,
        Reach::Server { server } => {
            let token = links.secrets().server_token(server)?.ok_or_else(|| {
                RpcError::new(
                    ErrorKind::Unavailable,
                    format!(
                        "this core is not signed in to {server}: run \
                         `dispatch-core server login {server}`"
                    ),
                )
            })?;
            Pipe::open_ws(server, &token).await?
        }
    };
    pipe.call("core.status", json!({})).await?;
    if matches!(reach, Reach::Server { .. }) {
        // Refused until this device is on the team's list; founding,
        // joining and recovering prove again once it is.
        let _ = super::server::prove(&mut pipe, &*links.secrets().device()?).await;
        return Ok((pipe, None));
    }
    let id = pipe.call("machine.whoami", json!({})).await.ok();
    let id = id.and_then(|v| v["id"].as_str().map(str::to_owned));
    Ok((pipe, id))
}

/// Keep one open pipe in use until it fails; returns why.
async fn serve(
    links: &Links,
    kernel: &Kernel,
    homes: &Homes,
    machine: &str,
    pipe: &mut Pipe,
    rx: &mut mpsc::UnboundedReceiver<Msg>,
) -> RpcError {
    loop {
        if let Err(err) = sync_machine(links, kernel, homes, machine, pipe).await
            && err.kind == ErrorKind::Unavailable
        {
            return err;
        }
        tokio::select! {
            () = tokio::time::sleep(POLL) => {}
            msg = rx.recv() => match msg {
                None => return RpcError::new(ErrorKind::Unavailable, "the core is stopping"),
                Some(Msg::Call { method, params, reply, .. }) => {
                    let answer = pipe.call(&method, params).await;
                    let broken = matches!(&answer, Err(e) if e.kind == ErrorKind::Unavailable);
                    let _ = reply.send(answer.clone());
                    if broken {
                        return answer.err().unwrap_or_else(|| RpcError::internal("pipe"));
                    }
                }
                Some(_) => {}
            },
        }
    }
}

/// The projects whose home is `machine`: (local id, id on the home, the
/// team when the project is sealed).
fn linked(
    kernel: &Kernel,
    machine: &str,
) -> Result<Vec<(String, String, Option<String>)>, RpcError> {
    kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT id, home_project, team FROM projects WHERE home_machine = ?1")?;
        let rows = stmt.query_map([machine], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

async fn sync_machine(
    links: &Links,
    kernel: &Kernel,
    homes: &Homes,
    machine: &str,
    pipe: &mut Pipe,
) -> Result<(), RpcError> {
    let server = links.servers().contains_key(machine);
    for (local, remote, team) in linked(kernel, machine)? {
        if let Some(team) = team {
            let project = super::sealed::SealedProject {
                local,
                remote,
                team,
            };
            super::sealed::sync(kernel, homes, &links.secrets(), pipe, &project).await?;
            continue;
        }
        if server {
            // A server homes only sealed projects; nothing it says about
            // an unsealed one is followed.
            continue;
        }
        pull(kernel, homes, pipe, &local, &remote).await?;
        if follow_home(links, kernel, homes, &local)? {
            continue;
        }
        if flush(kernel, pipe, &local, &remote).await? {
            pull(kernel, homes, pipe, &local, &remote).await?;
            reset(kernel, &local)?;
        }
    }
    Ok(())
}

/// After a pull: if the log says the project's home moved, follow it. To
/// this core, it becomes home here; to another core this one can reach,
/// the project links there. Returns whether the registration changed.
fn follow_home(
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

fn reset(kernel: &Kernel, project: &str) -> Result<(), RpcError> {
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
async fn pull(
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
                homes.with(local, |log| emit(w, local, events, log.state()))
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
async fn flush(
    kernel: &Kernel,
    pipe: &mut Pipe,
    local: &str,
    remote: &str,
) -> Result<bool, RpcError> {
    let queued = kernel.read(|conn| outbox::pending(conn, local))?;
    let sent = !queued.is_empty();
    for (seq, q) in queued {
        let command =
            serde_json::to_value(&q.command).map_err(|e| RpcError::internal(e.to_string()))?;
        let params =
            json!({ "project": remote, "cid": q.cid, "actor": q.actor, "command": command });
        let answer = pipe.call("link.submit", params).await?;
        let ack: Ack = serde_json::from_value(answer["ack"].clone())
            .map_err(|e| RpcError::internal(format!("ack: {e}")))?;
        if let Ack::Refused(refusal) = &ack {
            refused(kernel, pipe, local, remote, &q, refusal).await?;
        }
        kernel.write(|w| outbox::done(w.conn(), seq))?;
    }
    Ok(sent)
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
    if !matches!(refusal, home::Refusal::UnknownTask { .. }) {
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
