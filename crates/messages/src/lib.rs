//! Messages: mail between sessions and the operator. A message has a
//! delivery per recipient, each with its own state; inboxes, threads and
//! channels are views of them.

pub mod address;
mod api;
mod channels;
pub mod gates;
mod mail;
pub mod store;
mod unread;
pub mod validate;

use std::sync::Arc;

use kernel::methods::MethodTable;

pub use mail::{Mail, Sender};

/// Add the message methods, events and migrations; mail held for a session
/// arrives when it returns.
pub fn register(table: &mut MethodTable, sessions: &Arc<sessions::Sessions>) -> Arc<Mail> {
    let mail = Arc::new(Mail {
        sessions: sessions.clone(),
    });
    table.add_migrations(store::MIGRATIONS);
    api::register_events(table);
    api::register(table, &mail);
    channels::register(table, &mail);
    gates::register(table, &mail);
    unread::register(table, &mail);
    sessions.hook(mail.clone());
    mail
}
