//! Syncing a project's board with Linear and GitHub Issues.
//!
//! One core syncs a project at a time, and the project's line names it
//! (`sync.role`, `sync.take`, `sync.release`). Connections live in the
//! machine database (`integrate.connect`, `integrate.status`); passes run
//! on a timer while the core runs (`run_due`), or now (`integrate.sync`).
//! Pull requests are read and reviewed through `pr.*`; runs open and
//! watch theirs through [`GithubForge`].
//!
//! Linear beyond the pass: a person's own sign-in (`linear.signIn`), which
//! a connection may use instead of a token (`signed`), export,
//! import, coverage and capacity (`linear.export` …), and the tools agents
//! use (`linear.issue`, `linear.search`, `linear.state`, `linear.comment`,
//! `linear.watch`). An import's progress and cancel: `importing`.

mod browser;
mod callback;
mod connect;
mod connect_auth;
mod cutover;
mod extras;
mod forge;
mod github_defaults;
mod github_links;
mod importing;
mod local;
mod person;
mod role;
mod run;
mod sign_in;
mod signed;
mod store;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_linear;
mod tools;
mod watch;

use kernel::methods::MethodTable;

use crate::methods::task::board::Board;
pub use forge::GithubForge;
pub use importing::Imports;
pub(crate) use person::signed_in_as;
pub use role::RoleEvent;
pub(crate) use run::linear_clients;
pub use run::run_due;
pub(crate) use store::{keep_shared_doc, shared_doc};
pub(crate) use tools::{connection, failed};

/// Add the sync methods, events and migrations.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    let board = board.clone();
    role::register(table, &board);
    connect::register(table, &board);
    sign_in::register(table, &board);
    signed::register(table, &board);
    extras::register(table, &board);
    cutover::register(table, &board);
    importing::register(table, &board);
    tools::register(table, &board);
}
