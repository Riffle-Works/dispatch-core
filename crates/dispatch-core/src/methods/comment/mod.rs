//! Comments: replies, edits, mentions, backlinks and reactions.
//!
//! Owned by lane F (F1, F2, F3) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `methods/mod.rs` by step C0, so the lane adds its methods
//! here and never edits that file. A collection changes only through
//! `methods::collection::write`.

mod mention;
mod reaction;
#[cfg(test)]
mod tests;
mod thread;

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

/// Add this lane's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    mention::register(table, board);
    thread::register(table, board);
    reaction::register(table, board);
}
