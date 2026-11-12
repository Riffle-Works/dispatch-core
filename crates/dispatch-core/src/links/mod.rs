//! The core's links to its other machines, at run time.
//!
//! One worker per machine keeps a pipe open, reconnecting with backoff when
//! it drops, and every second (or when poked) brings each project whose home
//! is that machine up to date and sends its outbox. Method handlers, which
//! are synchronous, reach a worker through [`Links`].

pub mod outbox;
mod pipe;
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
use serde_json::Value;
use tokio::sync::mpsc;

use crate::homes::Homes;
use crate::team::store::Secrets;

/// How a machine's pipe is doing, as `machine list` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// `up`, `connecting` or `down`.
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

    pub fn status(&self, machine: &str) -> Status {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(machine)
            .cloned()
            .unwrap_or_else(|| Status::new("connecting", None, 0))
    }

    /// The name this core gives the machine whose id is `id`, if it has
    /// reached it.
    pub fn machine_with_id(&self, id: &str) -> Option<String> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(_, s)| s.machine_id.as_deref() == Some(id))
            .map(|(name, _)| name.clone())
    }

    fn set_status(&self, machine: &str, status: Status) {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(machine.to_owned(), status);
    }
}
