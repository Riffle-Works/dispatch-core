//! The workers: one per machine, keeping its pipe up and its projects in
//! step.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use link::backoff;
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::pipe::Pipe;
use super::plain;
use super::server::{Reach, Refused};
use super::{Links, Msg, Status};
use crate::homes::Homes;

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

/// Wait `wait`, answering calls with why the machine is unreachable.
/// Returns false when the core is stopping.
async fn wait_out(
    rx: &mut mpsc::UnboundedReceiver<Msg>,
    machine: &str,
    status: &Status,
    wait: Option<Duration>,
) -> bool {
    let sleep = tokio::time::sleep(wait.unwrap_or(Duration::MAX));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep, if wait.is_some() => return true,
            msg = rx.recv() => match msg {
                None => return false,
                Some(Msg::Call { reply, .. }) => {
                    let _ = reply.send(Err(unavailable(machine, status)));
                }
                Some(_) => {}
            },
        }
    }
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
    // Times in a row a server refused because the team is paused.
    let mut paused: u32 = 0;
    loop {
        links.set_status(&machine, Status::new("connecting", None, attempt));
        let (mut pipe, remote_id) = match open(&links, &reach).await {
            Ok(opened) => opened,
            Err(err) => {
                let status = Status::new("down", Some(err.message), attempt);
                links.set_status(&machine, status.clone());
                if !wait_out(&mut rx, &machine, &status, Some(backoff(attempt))).await {
                    return;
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
        let standing = if err.kind == ErrorKind::Forbidden {
            pipe.call("server.standing", json!({})).await.ok()
        } else {
            None
        };
        let Some(standing) = standing else {
            paused = 0;
            links.set_status(&machine, Status::new("down", Some(err.message), 0));
            continue;
        };
        drop(pipe);
        match super::server::refused(&err, &standing) {
            Refused::Paused(why) => {
                let status = Status::new("paused", Some(why), paused);
                links.set_status(&machine, status.clone());
                // Slowly: a paused team stays paused until someone pays.
                let wait = backoff(paused) * 6;
                if !wait_out(&mut rx, &machine, &status, Some(wait)).await {
                    return;
                }
                paused = paused.saturating_add(1);
            }
            Refused::Device(why) => {
                let status = Status::new("refused", Some(why), 0);
                links.set_status(&machine, status.clone());
                // Never again until the core restarts or the machine changes.
                wait_out(&mut rx, &machine, &status, None).await;
                return;
            }
        }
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
        match sync_machine(links, kernel, homes, machine, pipe).await {
            Err(err) if err.kind == ErrorKind::Unavailable => return err,
            // A server refusing this device's writes: the worker decides.
            Err(err)
                if err.kind == ErrorKind::Forbidden && links.servers().contains_key(machine) =>
            {
                return err;
            }
            _ => {}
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
        plain::pull(kernel, homes, pipe, &local, &remote).await?;
        if plain::follow_home(links, kernel, homes, &local)? {
            continue;
        }
        if plain::flush(kernel, pipe, &local, &remote).await? {
            plain::pull(kernel, homes, pipe, &local, &remote).await?;
            plain::reset(kernel, &local)?;
        }
    }
    Ok(())
}
