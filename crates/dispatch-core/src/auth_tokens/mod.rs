//! Personal API tokens (O3).
//!
//! Owned by lane O of `docs/plans/2026-12-06-linear-parity.md`. Declared in
//! `main.rs` and registered in `methods/mod.rs` by step C0, so the lane
//! never edits either.

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

/// Add this module's methods. None yet.
pub fn register(_table: &mut MethodTable, _board: &Board) {}
