//! The kernel: everything a Dispatch core and a Dispatch server share.

pub mod rpc;

/// The kernel's version, which is the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
