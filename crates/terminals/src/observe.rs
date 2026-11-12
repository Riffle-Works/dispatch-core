//! How other modules follow terminals: the sessions registry keeps one
//! session per terminal, and later modules hang notes off their ends.
//!
//! Observers are called inside the write that records the change, so what
//! they write commits (or not) with it.

use kernel::Write;
use kernel::rpc::RpcError;

use crate::store::Terminal;

/// What happened to a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// It started, or failed to (its `state` is then `ended`).
    Started,
    /// Its status, keep flag or program changed.
    Changed,
    /// Its program ended, was killed or was lost.
    Ended,
}

/// A module that follows terminals.
pub trait Observer: Send + Sync + std::fmt::Debug {
    /// A change, inside the write that records it.
    fn terminal(&self, w: &mut Write<'_>, change: Change, t: &Terminal) -> Result<(), RpcError>;

    /// Environment for the program about to start in terminal `terminal`
    /// (a new one, or a kept one getting a fresh shell).
    fn prepare(&self, _terminal: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The program printed something. Called often and outside any write:
    /// keep it cheap.
    fn activity(&self, _terminal: &str) {}
}
