//! Messages: mail between sessions and the operator. A message has a
//! delivery per recipient, each with its own state; inboxes, threads and
//! channels are views of them.

pub mod address;
mod api;
mod breaker;
mod channels;
mod deadline;
pub mod fence;
pub mod gates;
pub mod gateway;
mod gateway_api;
pub mod gateway_health;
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
pub mod wake;
mod wake_api;
mod wake_turn;
mod who;
pub mod withdraw;

use std::sync::Arc;

use kernel::methods::MethodTable;

pub use incoming::{Incoming, fail, notice, receive};
pub use mail::{Kin, Mail, Remote, Sender};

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
        kin: std::sync::OnceLock::new(),
    });
    table.add_migrations(store::MIGRATIONS);
    table.add_migrations(wake::MIGRATIONS);
    api::register_events(table);
    api::register(table, &mail);
    channels::register(table, &mail);
    gates::register(table, &mail);
    unread::register(table, &mail);
    read::register(table, &mail);
    wait::register(table, &mail);
    wake_api::register(table, &mail);
    gateway_api::register(table, &mail);
    sessions.hook(mail.clone());
    terminals.observe(mail.clone());
    mail
}
