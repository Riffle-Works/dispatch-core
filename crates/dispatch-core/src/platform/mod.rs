//! Everything that differs between operating systems.
//!
//! Nothing outside this module names an OS. Linux and macOS share `unix`;
//! Windows is `windows` (named pipes, its own process rules). What the
//! crates below also need (the local transport's blocking side, links,
//! private files) lives in `terminals::platform` and is used from there.

mod load;
pub use load::sample;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(test)]
pub use terminals::platform::{is_private, make_readable_by_all, symlink};
