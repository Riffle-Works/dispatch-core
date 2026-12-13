//! The kernel: everything a Dispatch core and a Dispatch server share.

pub mod cli;
pub mod compat;
pub mod conn;
pub mod events;
mod held;
mod kernel;
pub mod methods;
pub mod rpc;
pub mod schema;
pub mod store;
pub mod ws;

pub use held::Holder;
pub use kernel::{CoreInfo, Kernel, Write, with_kernel_methods};

/// The kernel's version, which is the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Milliseconds since the Unix epoch, the timestamp every record uses.
pub fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

/// Run a wait from a handler. Handlers are synchronous but run on the
/// core's async workers; this moves the wait off the worker's queue, so a
/// call the core holds for a while does not hold up other connections.
pub fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// `bytes` random bytes from the OS, as lowercase hex: for ids that must not
/// be guessed, and for tokens.
pub fn random_hex(bytes: usize) -> String {
    use std::fmt::Write as _;
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("the OS has randomness");
    raw.iter()
        .fold(String::with_capacity(bytes * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}
