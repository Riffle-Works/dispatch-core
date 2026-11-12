//! The core's links to its other machines, at run time.
//!
//! One worker per machine keeps a pipe open, reconnecting with backoff when
//! it drops, and every second (or when poked) brings each project whose home
//! is that machine up to date and sends its outbox. Method handlers, which
//! are synchronous, reach a worker through [`Links`].

pub mod outbox;
mod pipe;
mod plain;
mod sealed;
pub mod server;
pub mod worker;

use std::collections::BTreeMap;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::homes::Homes;
use crate::team::store::Secrets;

/// How a machine's pipe is doing, as `machine list` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// `up`, `connecting` or `down`; for a server also `paused` (the
    /// team's hosted service is paused for payment, tried again slowly) or
    /// `refused` (the server will not take this device's changes; not
    /// tried again until the core restarts).
    pub state: String,
    /// Since when, in milliseconds since the Unix epoch.
    pub since_ms: i64,
    /// Why it is down, as the pipe reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Reconnect attempts since it was last up.
    pub attempts: u32,
    /// The machine id its core reported when last up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
}

impl Status {
    fn new(state: &str, error: Option<String>, attempts: u32) -> Status {
        Status {
            state: state.into(),
            since_ms: kernel::now_ms(),
            error,
            attempts,
            machine_id: None,
        }
    }
}

/// A request a handler sends to a machine's worker.
pub enum Msg {
    /// Re-read the machines table.
    Refresh,
    /// Sync this machine now.
    Poke(String),
    /// Call a method on a machine and send back its answer.
    Call {
        machine: String,
        method: String,
        params: Value,
        reply: std_mpsc::Sender<Result<Value, RpcError>>,
    },
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Msg::Refresh => f.write_str("Refresh"),
            Msg::Poke(m) => write!(f, "Poke({m})"),
            Msg::Call {
                machine, method, ..
            } => write!(f, "Call({machine}, {method})"),
        }
    }
}

/// Run a blocking wait from a handler. Handlers run on the core's runtime;
/// waiting plainly would block the thread a just-woken worker was queued on,
/// so `block_in_place` hands that thread's queued tasks to another first.
pub fn blocking<T>(wait: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::block_in_place(wait),
        Err(_) => wait(),
    }
}

/// The handle every handler shares.
#[derive(Debug)]
pub struct Links {
    secrets: Arc<Secrets>,
    tx: mpsc::UnboundedSender<Msg>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<Msg>>>,
    status: Mutex<BTreeMap<String, Status>>,
    /// The machines that are Dispatch servers, by name, with their address.
    servers: Mutex<BTreeMap<String, String>>,
}

impl Links {
    /// Links for a core whose private state is `state` (its device keys go
    /// in `state/keys`).
    pub fn new(state: &std::path::Path) -> Arc<Links> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Links {
            secrets: Arc::new(Secrets::new(state.join("keys"))),
            tx,
            rx: Mutex::new(Some(rx)),
            status: Mutex::new(BTreeMap::new()),
            servers: Mutex::new(BTreeMap::new()),
        })
    }

    /// Start the workers on the current runtime. Called once by the server
    /// after the kernel opens; a kernel without it (the schema, tests) just
    /// never links.
    pub fn start(self: &Arc<Self>, kernel: Arc<Kernel>, homes: Arc<Homes>) {
        let rx = self
            .rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(rx) = rx {
            tokio::spawn(worker::supervise(self.clone(), kernel, homes, rx));
        }
    }

    /// This device's key files.
    pub fn secrets(&self) -> Arc<Secrets> {
        self.secrets.clone()
    }

    pub fn refresh(&self) {
        let _ = self.tx.send(Msg::Refresh);
    }

    pub fn poke(&self, machine: &str) {
        let _ = self.tx.send(Msg::Poke(machine.to_owned()));
    }

    /// Call a method on another machine's core and wait for the answer.
    pub fn call(&self, machine: &str, method: &str, params: Value) -> Result<Value, RpcError> {
        let (reply, answer) = std_mpsc::channel();
        let msg = Msg::Call {
            machine: machine.into(),
            method: method.into(),
            params,
            reply,
        };
        self.tx
            .send(msg)
            .map_err(|_| RpcError::new(ErrorKind::Unavailable, "links are not running"))?;
        blocking(|| answer.recv_timeout(Duration::from_secs(40))).map_err(|_| {
            RpcError::new(
                ErrorKind::Unavailable,
                format!("no answer from `{machine}`"),
            )
        })?
    }

    /// Prove to `machine`, when it is a Dispatch server, which key device
    /// this core's connection holds, so the server can name the device when
    /// its member is removed. A core home has no such method: nothing to do.
    pub fn prove(&self, machine: &str) -> Result<(), RpcError> {
        let challenge = match self.call(machine, "link.challenge", Value::Object(Map::new())) {
            Err(e) if e.kind == ErrorKind::MethodNotFound => return Ok(()),
            other => other?,
        };
        let proof = server::proof(&challenge, &*self.secrets.device()?)?;
        self.call(machine, "link.prove", proof).map(|_| ())
    }

    pub fn status(&self, machine: &str) -> Status {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(machine)
            .cloned()
            .unwrap_or_else(|| Status::new("connecting", None, 0))
    }

    /// The name this core gives the core whose machine id is `id`, if it
    /// has reached it. A server is never one: it could claim any id.
    pub fn machine_with_id(&self, id: &str) -> Option<String> {
        let servers = self.servers();
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(name, s)| s.machine_id.as_deref() == Some(id) && !servers.contains_key(*name))
            .map(|(name, _)| name.clone())
    }

    /// The machines that are Dispatch servers: name to address.
    pub fn servers(&self) -> BTreeMap<String, String> {
        self.servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The name of the machine that is the server at `address`.
    pub fn machine_for_server(&self, address: &str) -> Option<String> {
        let address = address.trim_end_matches('/');
        self.servers()
            .into_iter()
            .find(|(_, url)| url == address)
            .map(|(name, _)| name)
    }

    fn set_servers(&self, servers: BTreeMap<String, String>) {
        *self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = servers;
    }

    fn set_status(&self, machine: &str, status: Status) {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(machine.to_owned(), status);
    }
}
