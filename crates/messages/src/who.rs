//! Who mail is from and where it can go beyond this core's own sessions:
//! the sender of a call, agents that live through several sessions, and
//! teammates on other cores.

use kernel::rpc::RpcError;
use rusqlite::Connection;
use sessions::store::Session;

use crate::address;
use crate::store::{self, DeliveryState, Message};

/// Who is sending: their address, and their session when they are one.
#[derive(Debug, Clone)]
pub struct Sender {
    pub address: String,
    pub session: Option<Session>,
    /// Other addresses mail for this sender went to: for a run's session,
    /// the run's own address and its earlier sessions'. Mail to any of
    /// them is this sender's to read and answer.
    pub also: Vec<String>,
}

impl Sender {
    /// Whether `address` is this sender's, under any of its addresses.
    pub fn is(&self, address: &str) -> bool {
        self.address == address || self.also.iter().any(|a| a == address)
    }

    /// Whether this sender sent or received anything in `thread`.
    pub fn participates(&self, conn: &Connection, thread: &str) -> Result<bool, RpcError> {
        for address in std::iter::once(&self.address).chain(&self.also) {
            if store::participates(conn, thread, address)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether this sender is a person (the operator), who may decide.
    pub fn is_person(&self) -> bool {
        self.session.is_none()
    }

    /// The core itself, as the sender of notices.
    pub fn system() -> Sender {
        Sender {
            address: address::SYSTEM.to_owned(),
            session: None,
            also: Vec::new(),
        }
    }
}

/// Agents that live through more than one session: a run's agent gets a
/// new session each phase, and is addressed as `run:<id>` throughout.
/// Whoever hosts such agents says which addresses are one agent's.
pub trait Kin: Send + Sync + std::fmt::Debug {
    /// The other addresses of the agent `session` belongs to, most
    /// telling first; empty for a session that is its own agent.
    fn aliases(&self, conn: &Connection, session: &Session) -> Result<Vec<String>, RpcError>;
    /// Whether `run` is a run here whose agent can still be reached.
    fn run_known(&self, conn: &Connection, run: &str) -> Result<bool, RpcError>;
}

/// Mail to teammates' sessions and people on other cores: who they are,
/// and putting a message on its way to one.
pub trait Remote: Send + Sync + std::fmt::Debug {
    /// Whether `address` is a teammate's, and the state mail to it starts
    /// in: `held` when their core will hold it (the session has ended),
    /// else `notified`. `Ok(None)` when it is not a teammate's at all, an
    /// error when it is but cannot take mail now (the device left the
    /// team). `conn` is the machine database, open for the caller's write.
    fn recipient(
        &self,
        conn: &Connection,
        address: &str,
    ) -> Result<Option<DeliveryState>, RpcError>;
    /// Send `message`, just stored here, on to `to`, an address
    /// `recipient` accepted, inside the same write.
    fn send(
        &self,
        conn: &Connection,
        sender: &Sender,
        message: &Message,
        to: &str,
    ) -> Result<(), RpcError>;
}
