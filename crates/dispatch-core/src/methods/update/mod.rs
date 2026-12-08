//! Projects and initiatives (lane G of
//! `docs/plans/2026-12-06-linear-parity.md`): a container's own fields
//! (G1, G3), updates with health (G2) and initiatives rolled up (G3).
//! `home::containers` and `planning::initiatives` decide; these read and
//! write through `methods::collection::write`.
//!
//! Registered in `methods/mod.rs` by step C0, so the lane adds its methods
//! here and never edits that file.

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;

mod container;
mod initiative;
mod post;
#[cfg(test)]
mod tests;

/// Add this lane's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    container::register(table, board);
    post::register(table, board);
    initiative::register(table, board);
}
