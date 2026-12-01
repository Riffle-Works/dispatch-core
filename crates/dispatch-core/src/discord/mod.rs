//! Discord, built into the core: a gateway that reaches people in Discord
//! with nothing else to run. Set up with `dispatch-core discord connect`.

pub mod bridge;
pub mod config;
pub mod connect;
mod connection;
pub mod methods;
pub mod protocol;
pub mod rest;
mod run;

pub use run::Discord;
