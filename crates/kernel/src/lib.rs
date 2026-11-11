//! The kernel: everything a Dispatch core and a Dispatch server share.

pub mod cli;
mod kernel;
pub mod methods;
pub mod rpc;
pub mod schema;

pub use kernel::{CoreInfo, Kernel};

/// The kernel's version, which is the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
