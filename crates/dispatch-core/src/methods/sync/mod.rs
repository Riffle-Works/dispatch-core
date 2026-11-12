//! Syncing a project's board with Linear and GitHub Issues.
//!
//! One core syncs a project at a time, and the project's line names it
//! (`sync.role`, `sync.take`, `sync.release`). Connections live in the
//! machine database (`integrate.connect`, `integrate.status`); passes run
//! on a timer while the core runs (`run_due`), or now (`integrate.sync`).
//! Pull requests are read and reviewed through `pr.*`; runs open and
//! watch theirs through [`GithubForge`].

mod connect;
mod forge;
mod local;
mod role;
mod run;
mod store;
#[cfg(test)]
mod tests;

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;
pub use forge::GithubForge;
pub use role::RoleEvent;
pub use run::run_due;

/// Add the sync methods, events and migrations.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    let board = board.clone();
    role::register(table, &board);
    connect::register(table, &board);
}
