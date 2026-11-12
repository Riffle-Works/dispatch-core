//! Everything that differs between operating systems.
//!
//! Nothing outside this module names an OS. Linux and macOS share `unix`;
//! Windows will be one more file here (named pipes, its own process rules),
//! not a change anywhere else.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(not(unix))]
compile_error!("dispatch-core runs on Linux and macOS for now; Windows is a later phase");
