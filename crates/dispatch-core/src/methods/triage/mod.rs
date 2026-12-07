//! Triage: accept, decline, duplicate, snooze, and who is responsible.
//!
//! Owned by lane K (K1, K2, K3) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `methods/mod.rs` by step C0, so the lane adds its methods
//! here and never edits that file. A collection changes only through
//! `methods::collection::write`.

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

/// Add this lane's methods. None yet.
pub fn register(_table: &mut MethodTable, _board: &Board) {}
