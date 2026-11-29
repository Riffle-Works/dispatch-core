//! Sessions: every session on this machine, one record type for anything
//! doing work, with the status it reported and what the core saw itself.
//!
//! A terminal the core started is a session (`registry` follows terminals);
//! later an agent that joins through the MCP is one too. Status words are
//! herdr's. `stalled` and `ended` are observed by the core, never reported.

mod api;
pub mod join;
pub mod purpose;
mod registry;
pub mod store;
pub mod tokens;

use std::sync::Arc;

use kernel::methods::MethodTable;

pub use registry::{STALL_AFTER, SessionHook, Sessions, TeammateEvent, Teammates, may_stall};

/// Add the session methods, events, snapshot part and migrations, and
/// follow `terminals`.
pub fn register(
    table: &mut MethodTable,
    sessions: &Arc<Sessions>,
    terminals: &Arc<terminals::Terminals>,
) {
    table.add_migrations(store::MIGRATIONS);
    api::register_events(table, sessions);
    api::register_methods(table, sessions);
    join::register(table, sessions);
    purpose::register(table, sessions);
    terminals.observe(sessions.clone());
    terminals.set_identify(sessions.clone());
}

/// The operator's handle in addresses: the OS user name, lowercased, with
/// anything outside `a-z 0-9 . _ -` turned into `-`.
pub fn operator_from_env() -> String {
    let raw = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "me".into());
    let handle: String = raw
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if handle.is_empty() {
        "me".into()
    } else {
        handle
    }
}

/// How long a silent session waits to be called stalled:
/// `DISPATCH_STALL_AFTER_MS` when set (tests shrink it), else two minutes.
pub fn stall_after_from_env() -> std::time::Duration {
    std::env::var("DISPATCH_STALL_AFTER_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(STALL_AFTER, std::time::Duration::from_millis)
}
