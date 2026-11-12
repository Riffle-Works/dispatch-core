//! Where a session's core keeps its state.
//!
//! `~/.dispatch/core/<session>/`, beside today's `~/.dispatch/` files and
//! never inside them. `DISPATCH_SESSION` picks the session and
//! `DISPATCH_CORE_HOME` moves the whole tree, which every test does.

use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;

/// Every file a session's core uses.
#[derive(Debug, Clone)]
pub struct Paths {
    pub session: String,
    pub dir: PathBuf,
    pub socket: PathBuf,
    pub db: PathBuf,
    /// Held by the one core serving this session.
    pub lock: PathBuf,
    pub pid: PathBuf,
    /// The background core's stderr.
    pub log: PathBuf,
    /// One directory per terminal, where its holder keeps its socket.
    pub terminals: PathBuf,
    /// The operator token, rewritten by each core that starts. Only the
    /// operator's user can read it; no session is given it.
    pub operator_token: PathBuf,
}

impl Paths {
    /// Read the session and home from the environment.
    pub fn from_env() -> Result<Paths, RpcError> {
        let session = std::env::var("DISPATCH_SESSION").unwrap_or_else(|_| "default".into());
        let home = match std::env::var_os("DISPATCH_CORE_HOME") {
            Some(home) => PathBuf::from(home),
            None => std::env::home_dir()
                .ok_or_else(|| {
                    RpcError::internal("no home directory").hint("Set DISPATCH_CORE_HOME.")
                })?
                .join(".dispatch")
                .join("core"),
        };
        Paths::new(&home, &session)
    }

    pub fn new(home: &Path, session: &str) -> Result<Paths, RpcError> {
        check_session(session)?;
        let dir = home.join(session);
        Ok(Paths {
            session: session.to_owned(),
            socket: dir.join("core.sock"),
            db: dir.join("machine.db"),
            lock: dir.join("core.lock"),
            pid: dir.join("core.pid"),
            log: dir.join("core.log"),
            terminals: dir.join("terminals"),
            operator_token: dir.join("operator.token"),
            dir,
        })
    }
}

/// A session name becomes a directory name, so it is kept to safe characters.
fn check_session(session: &str) -> Result<(), RpcError> {
    let ok = !session.is_empty()
        && session.len() <= 64
        && !session.starts_with('.')
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(
            RpcError::invalid_params(format!("DISPATCH_SESSION `{session}` is not a valid name"))
                .hint("Use letters, digits, `-`, `_` and `.`, up to 64 characters."),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_a_directory_under_home() {
        let p = Paths::new(Path::new("/h"), "work").unwrap();
        assert_eq!(p.socket, PathBuf::from("/h/work/core.sock"));
        assert_eq!(p.db, PathBuf::from("/h/work/machine.db"));
    }

    #[test]
    fn unsafe_session_names_are_refused() {
        for bad in ["", "..", "../x", "a/b", ".hidden", "a b"] {
            assert!(Paths::new(Path::new("/h"), bad).is_err(), "{bad:?}");
        }
    }
}
