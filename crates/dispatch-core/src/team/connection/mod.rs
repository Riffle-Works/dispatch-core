//! Connections: a teammate, or their agent, reaching an agent on this
//! machine. A team shares a sealed line, and mail on it is the one way
//! someone else's machine reaches an agent here (a run's agent may even be
//! woken by it), so this is where the person says who may.
//!
//! - [`rules`] decides, from the team's setting and what came before.
//! - [`arrive`] applies it to each message the line delivers, before any
//!   inbox holds it.
//! - [`judge`] and [`grade`] are the Overseer's grade, for `overseer`.
//! - [`store`] keeps the setting and the record, and [`api`] serves both.

mod api;
pub mod arrive;
mod grade;
mod judge;
pub mod rules;
pub mod store;

pub use api::{end_departed, register};
pub use grade::start;

use schemars::JsonSchema;
use serde::Serialize;

pub const EVENT: &str = "connection.changed";

/// What `connection.changed` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    pub connection: store::Connection,
}
