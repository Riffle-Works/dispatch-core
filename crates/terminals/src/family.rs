//! Parents and children. A program a session starts (from inside its own
//! terminal, with its session token) is that session's child: the session
//! may look after it, and it ends when its parent's terminal ends unless it
//! was started to outlive it. A session may touch only its children and its
//! own terminal; the operator may touch any.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::Caller;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::Connection;

use crate::runtime::Terminals;
use crate::store::{self, Terminal};

/// How terminals learn which session a caller is. The session registry
/// provides it.
pub trait Identify: Send + Sync + std::fmt::Debug {
    /// The calling session's id, or `None` for the operator.
    fn session_of(&self, conn: &Connection, caller: Caller) -> Result<Option<String>, RpcError>;
}

impl Terminals {
    /// The calling session, or `None` for the operator.
    pub fn caller_session(
        &self,
        conn: &Connection,
        caller: Caller,
    ) -> Result<Option<String>, RpcError> {
        match (caller.session_row(), self.identify()) {
            (None, _) => Ok(None),
            (Some(_), Some(identify)) => identify.session_of(conn, caller),
            (Some(_), None) => Err(RpcError::new(
                ErrorKind::Forbidden,
                "sessions are not known in this process",
            )),
        }
    }

    /// Find a terminal the caller may act on: any for the operator; for a
    /// session, its children and its own terminal. A name with a machine in
    /// it (`machine/id`) is another machine's, which only that core can act
    /// on: this one refuses rather than look for a local match.
    pub fn owned(&self, kernel: &Kernel, caller: Caller, key: &str) -> Result<Terminal, RpcError> {
        if let Some((machine, _)) = key.split_once('/') {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                format!(
                    "terminal `{key}` is on machine `{machine}`; only its own core can act on it"
                ),
            )
            .hint("Use `--on <machine>` for one of your own machines."));
        }
        kernel.read(|c| {
            let t = store::find(c, key)?;
            match self.caller_session(c, caller)? {
                None => Ok(t),
                Some(me) if t.parent.as_deref() == Some(&me) || t.id == me => Ok(t),
                Some(me) => Err(RpcError::new(
                    ErrorKind::Forbidden,
                    format!("session `{me}` may act only on terminals it started"),
                )),
            }
        })
    }

    /// The terminals a caller may see: all for the operator; for a session,
    /// its children and its own terminal.
    pub fn visible(&self, kernel: &Kernel, caller: Caller) -> Result<Vec<Terminal>, RpcError> {
        kernel.read(|c| {
            let all = store::list(c)?;
            Ok(match self.caller_session(c, caller)? {
                None => all,
                Some(me) => all
                    .into_iter()
                    .filter(|t| t.parent.as_deref() == Some(&me) || t.id == me)
                    .collect(),
            })
        })
    }

    /// The terminal `parent` (a terminal's session) ended: end the children
    /// that do not outlive it, off this thread.
    pub(crate) fn end_children(self: &Arc<Self>, kernel: &Kernel, parent: &str) {
        let Ok(children) = kernel.read(|c| store::dependents(c, parent)) else {
            return;
        };
        for child in children {
            let terminals = self.clone();
            std::thread::spawn(move || {
                if let Some(kernel) = terminals.kernel() {
                    let _ = terminals.kill(&kernel, &child);
                }
            });
        }
    }
}
