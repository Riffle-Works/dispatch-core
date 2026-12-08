//! Notifications (lane E of `docs/plans/2026-12-06-linear-parity.md`):
//! who follows a task (E1), your inbox (E2), where it is delivered (E3),
//! and reminders and due dates (E4). `notify` decides; this module reads
//! the boards, keeps each person's marks and emits the events.
//!
//! Registered in `methods/mod.rs` by step C0, so the lane adds its methods
//! here and never edits that file.

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

mod deliver;
mod follow;
mod inbox;
mod store;
#[cfg(test)]
mod tests;

/// Add this lane's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    follow::register(table, board);
    inbox::register(table, board);
    deliver::register(table, board);
}
