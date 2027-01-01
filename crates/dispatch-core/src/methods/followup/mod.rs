//! Follow-ups: a person's todo items, each tied to the session or run that
//! produced it (`docs/plans/2026-12-08-followups.md`). Kept in the machine
//! database, filed by agents with the tool, captured from final messages,
//! and promoted into tasks.

use kernel::methods::MethodTable;

mod api;
pub use api::drop_for_project;
pub mod extract;
#[cfg(test)]
mod extract_tests;
pub mod scan;
mod store;
#[cfg(test)]
mod tests;

/// Add the follow-up methods, event and table.
pub fn register(table: &mut MethodTable) {
    table.add_migrations(store::MIGRATIONS);
    api::register(table);
}
