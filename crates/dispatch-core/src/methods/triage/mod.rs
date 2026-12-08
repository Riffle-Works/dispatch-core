//! Triage (lane K of `docs/plans/2026-12-06-linear-parity.md`): accept,
//! decline, duplicate and snooze, and who is on duty (K1); requests from
//! outside filed into triage (K2); and the Overseer's proposals (K3).
//!
//! Registered in `methods/mod.rs` by step C0, so the lane adds its methods
//! here and never edits that file.

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

mod act;
mod decide;
mod duty;
mod intake;
mod suggest;
// The proposal itself lives with the Overseer, in the lane's own file.
#[path = "../overseer/triage.rs"]
mod suggestion;
#[cfg(test)]
mod tests;

/// Add this lane's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(duty::MIGRATIONS);
    act::register(table, board);
    duty::register(table, board);
    intake::register(table, board);
    suggest::register(table, board);
}
