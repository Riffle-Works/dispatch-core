//! Everything that differs between operating systems.
//!
//! Nothing outside this module names an OS. Linux and macOS share `unix`;
//! Windows is `windows` (named pipes, its own process rules). What the
//! crates below also need (the local transport's blocking side, links,
//! private files) lives in `terminals::platform` and is used from there.

mod load;
pub use load::sample;

/// The shell [`shell`] runs a command line with, and so how its words are
/// quoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// `/bin/sh -c`.
    #[cfg_attr(windows, allow(dead_code))]
    Posix,
    /// `cmd /C`.
    Cmd,
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(unix)]
mod unix_clock;
#[cfg(unix)]
pub use unix_clock::{utc_offset, zone_name};
#[cfg(unix)]
mod beneath_unix;
#[cfg(unix)]
pub use beneath_unix::write_beneath;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows_clock;
#[cfg(windows)]
pub use windows_clock::{utc_offset, zone_name};
#[cfg(windows)]
mod beneath_windows;
#[cfg(windows)]
pub use beneath_windows::write_beneath;

/// A fresh name for the file a write fills before it is renamed into place.
fn temp_name(name: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(".{name}.{}-{at}-{n}.tmp", std::process::id())
}

#[cfg(test)]
pub use terminals::platform::{is_private, make_readable_by_all, symlink};
