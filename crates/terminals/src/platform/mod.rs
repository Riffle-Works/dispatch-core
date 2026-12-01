//! Everything that differs between operating systems, for this crate and the
//! crates above it that have no `platform` of their own: the local transport
//! (Unix sockets; named pipes on Windows), detaching and signalling
//! processes, and the few file operations whose meaning differs (links,
//! private files). Nothing else names an OS.
//!
//! A local listener is reached by a path on every system. On Unix the path
//! is the socket. On Windows it is a marker file, and the pipe's name is
//! derived from the path, so whoever knows the path reaches the pipe.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
