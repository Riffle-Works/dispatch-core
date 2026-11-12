//! The kernel: everything a Dispatch core and a Dispatch server share.

pub mod cli;
pub mod compat;
pub mod conn;
pub mod events;
mod kernel;
pub mod methods;
pub mod rpc;
pub mod schema;
pub mod store;
pub mod ws;

pub use kernel::{CoreInfo, Kernel, Write};

/// The kernel's version, which is the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Milliseconds since the Unix epoch, the timestamp every record uses.
pub fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}
