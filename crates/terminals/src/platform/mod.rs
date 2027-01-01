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

pub mod acl;
mod process;
pub use process::*;
#[cfg(windows)]
mod file_acl;
#[cfg(windows)]
mod own_stdio;
#[cfg(windows)]
mod pipe_owner;
#[cfg(windows)]
mod programs;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use file_acl::{is_private, make_private, make_readable_by_all, owner};
#[cfg(windows)]
pub use pipe_owner::{open_client, pipe_server};
#[cfg(windows)]
pub use programs::program;
#[cfg(windows)]
pub use windows::*;

/// [`canonical`], called on a path: the one way a path is made real here, so
/// two of them compare and every program opens what is kept of them.
pub trait Canonical {
    fn canonical(&self) -> std::io::Result<std::path::PathBuf>;
}

impl Canonical for std::path::Path {
    fn canonical(&self) -> std::io::Result<std::path::PathBuf> {
        canonical(self)
    }
}

/// Whether a pipe's owner is this user: the owner SID is exactly this
/// process's user SID, byte for byte (as `EqualSid` compares). A SID that
/// could not be read (empty) never matches.
pub fn same_user(server_sid: &[u8], own_sid: &[u8]) -> bool {
    !own_sid.is_empty() && server_sid == own_sid
}

#[cfg(test)]
mod tests {
    use super::same_user;

    #[test]
    fn only_the_same_user_sid_is_this_user() {
        let me = [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 7, 0, 0, 0];
        let mut other = me;
        other[15] = 8;
        assert!(same_user(&me, &me));
        assert!(!same_user(&other, &me), "another user");
        assert!(!same_user(&me[..8], &me), "a prefix is not the user");
        assert!(!same_user(&[], &[]), "nothing read is nobody");
    }
}
