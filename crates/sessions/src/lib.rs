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

/// The variable naming the person a core belongs to, where the OS user is
/// someone else: on a server, `root` or `ubuntu`. `cloud add` sets it, so a
/// person is the same `me` on every machine of theirs.
pub const OPERATOR_VAR: &str = "DISPATCH_OPERATOR";

/// The person this core belongs to, as they named themselves.
pub fn operator_name() -> Option<String> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    var(OPERATOR_VAR).or_else(|| var("USER"))
}

/// The operator's handle in addresses: their name, lowercased, with
/// anything outside `a-z 0-9 . _ -` turned into `-`.
pub fn operator_from_env() -> String {
    let raw = operator_name()
        .or_else(|| std::env::var("USERNAME").ok())
        .unwrap_or_else(|| "me".into());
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
