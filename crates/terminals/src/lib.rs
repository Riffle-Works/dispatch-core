//! Terminals: programs held in terminals that outlive the core.
//!
//! Each terminal has a holder, a small process that owns the PTY and the
//! program in it (`holder`). The core follows each holder over its socket
//! (`link`, `runtime`), keeps the records in the machine database (`store`),
//! and serves the `terminal.*` methods (`api`).

mod api;
mod attach;
mod attach_api;
mod control;
mod events;
pub mod family;
pub mod frame;
pub mod holder;
pub mod link;
pub mod observe;
pub mod platform;
mod runtime;
mod screen;
mod spawn;
pub mod status;
pub mod store;
mod text;
mod viewer;

pub use api::{folder, register, shell_argv};
pub use runtime::Terminals;

/// Run blocking work from a handler. Handlers are synchronous but run on the
/// core's async workers; this moves the wait off the worker's queue.
pub fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}
