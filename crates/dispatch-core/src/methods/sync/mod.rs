//! Syncing a project's board with Linear and GitHub Issues.
//!
//! One core syncs a project at a time, and the project's line names it
//! (`sync.role`, `sync.take`, `sync.release`).

mod role;

use std::sync::Arc;

use kernel::methods::MethodTable;

use crate::homes::Homes;
use crate::methods::task::board::Board;
pub use role::RoleEvent;

/// Add the sync methods, events and migrations.
pub fn register(table: &mut MethodTable, homes: Arc<Homes>) {
    let board = Board { homes };
    role::register(table, &board);
}
