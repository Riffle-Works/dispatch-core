//! Messages: mail between sessions and the operator. A message has a
//! delivery per recipient, each with its own state; inboxes, threads and
//! channels are views of them.

pub mod address;
mod api;
mod channels;
mod deadline;
pub mod fence;
pub mod gates;
pub mod hearing;
mod incoming;
mod mail;
mod model;
mod notes;
mod read;
pub mod store;
mod unread;
pub mod validate;
mod wait;

use std::sync::Arc;

use kernel::methods::MethodTable;

pub use incoming::{Incoming, fail, notice, receive};
pub use mail::{Mail, Remote, Sender};

/// Add the message methods, events and migrations; mail held for a session
/// arrives when it returns.
pub fn register(
    table: &mut MethodTable,
    sessions: &Arc<sessions::Sessions>,
    terminals: &Arc<terminals::Terminals>,
) -> Arc<Mail> {
    let mail = Arc::new(Mail {
        sessions: sessions.clone(),
        noted_blocked: std::sync::Mutex::default(),
        remote: std::sync::OnceLock::new(),
    });
    table.add_migrations(store::MIGRATIONS);
    api::register_events(table);
    api::register(table, &mail);
    channels::register(table, &mail);
    gates::register(table, &mail);
    unread::register(table, &mail);
    read::register(table, &mail);
    wait::register(table, &mail);
    sessions.hook(mail.clone());
    terminals.observe(mail.clone());
    mail
}
