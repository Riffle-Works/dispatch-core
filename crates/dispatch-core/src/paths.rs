//! Where a session's core keeps its state.
//!
//! `<home>/<session>/`. `DISPATCH_SESSION` picks the session and
//! `DISPATCH_CORE_HOME` sets the home, which every test does. Without it the
//! home is `core` under the platform's data root (`~/.local/share/dispatch`
//! on macOS and Linux): never under `~/.dispatch`, the older Dispatch app's.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;

use crate::platform;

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
        let home = core_home(
            std::env::var_os("DISPATCH_CORE_HOME"),
            platform::data_root(),
        )?;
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

/// The core's home: `DISPATCH_CORE_HOME` when set, else `<data root>/core`.
pub fn core_home(set: Option<OsString>, data_root: Option<PathBuf>) -> Result<PathBuf, RpcError> {
    match set {
        Some(home) => Ok(PathBuf::from(home)),
        None => data_root
            .map(|root| root.join("core"))
            .ok_or_else(|| RpcError::internal("no home directory").hint("Set DISPATCH_CORE_HOME.")),
    }
}

/// The default home through 1.0.1, inside the older app's `~/.dispatch`.
pub fn old_default(user_home: &Path) -> PathBuf {
    user_home.join(".dispatch").join("core")
}

/// One line for whoever starts this session's core from the default home
/// while its state is still at the old default: nothing is moved, so it
/// would otherwise start empty without a word.
pub fn moved_notice(paths: &Paths) -> Option<String> {
    if std::env::var_os("DISPATCH_CORE_HOME").is_some() {
        return None;
    }
    notice(&old_default(&std::env::home_dir()?), paths)
}

/// `moved_notice` once the home is known to be the default: the session has
/// a database at `old` and no folder yet at its new place.
fn notice(old: &Path, paths: &Paths) -> Option<String> {
    let new = paths.dir.parent()?;
    let had = old.join(&paths.session).join("machine.db");
    if new == old || !had.exists() || paths.dir.exists() {
        return None;
    }
    Some(format!(
        "dispatch-core: starting empty in {}; your earlier state is in {} (not moved). \
         To keep using it, set DISPATCH_CORE_HOME={} or move it there.",
        new.display(),
        old.display(),
        old.display()
    ))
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
    fn the_env_home_wins_over_the_default() {
        let home = core_home(Some("/mine".into()), Some(PathBuf::from("/data/dispatch")));
        assert_eq!(home.unwrap(), PathBuf::from("/mine"));
    }

    #[test]
    fn the_default_home_is_core_under_the_data_root() {
        let home = core_home(None, Some(PathBuf::from("/data/dispatch")));
        assert_eq!(home.unwrap(), PathBuf::from("/data/dispatch/core"));
        assert!(core_home(None, None).is_err());
    }

    #[test]
    fn state_left_at_the_old_default_is_named_with_both_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old");
        std::fs::create_dir_all(old.join("default")).unwrap();
        std::fs::write(old.join("default/machine.db"), "").unwrap();
        let new = Paths::new(&tmp.path().join("new"), "default").unwrap();

        let line = notice(&old, &new).expect("a notice");
        assert!(!line.contains('\n'));
        assert!(
            line.contains(&tmp.path().join("new").display().to_string()),
            "{line}"
        );
        assert!(line.contains(&old.display().to_string()), "{line}");

        // Once the new place has the session, it is used and nothing is said.
        std::fs::create_dir_all(&new.dir).unwrap();
        assert_eq!(notice(&old, &new), None);
    }

    #[test]
    fn nothing_is_said_without_state_at_the_old_default() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old");
        let new = Paths::new(&tmp.path().join("new"), "default").unwrap();
        assert_eq!(notice(&old, &new), None);
        // Another session's state there is not this session's.
        std::fs::create_dir_all(old.join("work")).unwrap();
        std::fs::write(old.join("work/machine.db"), "").unwrap();
        assert_eq!(notice(&old, &new), None);
    }

    #[test]
    fn unsafe_session_names_are_refused() {
        for bad in ["", "..", "../x", "a/b", ".hidden", "a b"] {
            assert!(Paths::new(Path::new("/h"), bad).is_err(), "{bad:?}");
        }
    }
}
