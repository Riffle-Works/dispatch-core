//! Starting, finding and stopping the session's one core.
//!
//! Any command that needs the core starts it when none runs. Exactly one
//! core serves a session: the one holding `core.lock`. Two commands that
//! race to start it each spawn a core; the loser finds the lock taken and
//! exits, and both commands connect to the winner.

use std::fs::{File, OpenOptions, TryLockError};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use kernel::rpc::{ErrorKind, RpcError};

use crate::client::Client;
use crate::paths::Paths;
use crate::platform;

/// How long a command waits for a core it started, or for one to stop.
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

/// Connect to the session's core, starting it first if none runs.
///
/// The core this command started is started again only once it has exited
/// and no core holds the lock (it lost a race with a core that was shutting
/// down). A core still starting up has not taken the lock yet, so a free
/// lock alone does not mean none is coming.
///
/// Only a socket nobody listens on starts a core: a core that listens but
/// does not answer is reported, not raced.
pub fn connect_or_start(paths: &Paths) -> Result<Client, RpcError> {
    match Client::open(paths) {
        Err(err) if err.kind == ErrorKind::Unavailable => {}
        opened => return opened?.authenticated(),
    }
    let mut started = start(paths)?;
    let deadline = Instant::now() + WAIT;
    loop {
        match Client::open(paths) {
            Err(err) if err.kind == ErrorKind::Unavailable && Instant::now() < deadline => {
                if exited(&mut started) && try_lock(paths)?.is_some() {
                    started = start(paths)?;
                }
                std::thread::sleep(POLL);
            }
            Err(err) if err.kind == ErrorKind::Unavailable => {
                return Err(RpcError::new(
                    ErrorKind::Unavailable,
                    format!(
                        "started a core but it did not answer within {}s",
                        WAIT.as_secs()
                    ),
                )
                .hint(format!("Read {}.", paths.log.display())));
            }
            opened => return opened?.authenticated(),
        }
    }
}

/// Whether a core this command started has exited (reaping it if so).
fn exited(child: &mut Child) -> bool {
    !matches!(child.try_wait(), Ok(None))
}

/// Spawn `dispatch-core core run` in the background, its output appended
/// to `core.log`.
fn start(paths: &Paths) -> Result<Child, RpcError> {
    if let Some(line) = crate::paths::moved_notice(paths) {
        eprintln!("{line}");
    }
    platform::make_private_dir(&paths.dir)
        .map_err(|err| RpcError::internal(format!("create {}: {err}", paths.dir.display())))?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .map_err(|err| RpcError::internal(format!("open {}: {err}", paths.log.display())))?;
    let exe = std::env::current_exe()
        .map_err(|err| RpcError::internal(format!("find this program: {err}")))?;
    let mut cmd = Command::new(exe);
    cmd.args(["core", "run"])
        .env("DISPATCH_SESSION", &paths.session)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    platform::detach(&mut cmd)
        .spawn()
        .map_err(|err| RpcError::internal(format!("start the core: {err}")))
}

/// The lock that makes a core the session's one core. `None` when another
/// process holds it.
pub fn try_lock(paths: &Paths) -> Result<Option<File>, RpcError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&paths.lock)
        .map_err(|err| RpcError::internal(format!("open {}: {err}", paths.lock.display())))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(RpcError::internal(format!(
            "lock {}: {err}",
            paths.lock.display()
        ))),
    }
}

/// Wait until no core holds the session's lock.
pub fn wait_until_stopped(paths: &Paths) -> Result<(), RpcError> {
    let deadline = Instant::now() + WAIT;
    while try_lock(paths)?.is_none() {
        if Instant::now() > deadline {
            return Err(
                RpcError::new(ErrorKind::Unavailable, "the core did not stop in time")
                    .hint(format!("Read {}.", paths.log.display())),
            );
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

/// Stop the session's core if one runs. Returns whether one did.
pub fn stop(paths: &Paths) -> Result<bool, RpcError> {
    let mut client = match Client::open(paths) {
        Ok(client) => client.authenticated()?,
        Err(err) if err.kind == ErrorKind::Unavailable => return Ok(false),
        Err(err) => return Err(err),
    };
    client.stop()?;
    wait_until_stopped(paths)?;
    Ok(true)
}

/// The last `lines` lines of the core's log.
pub fn log_tail(paths: &Paths, lines: usize) -> Result<String, RpcError> {
    let text = match std::fs::read_to_string(&paths.log) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(RpcError::internal(format!(
                "read {}: {err}",
                paths.log.display()
            )));
        }
    };
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;

    use super::*;

    /// A core whose answer to `core.stop` never makes it out: it hears the
    /// call, then ends its connections and lets go of the lock.
    #[test]
    fn a_core_gone_before_it_answers_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), "s").unwrap();
        std::fs::create_dir_all(&paths.dir).unwrap();
        let lock = try_lock(&paths).unwrap().unwrap();
        let listener = UnixListener::bind(&paths.socket).unwrap();
        let core = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut heard = String::new();
            BufReader::new(stream).read_line(&mut heard).unwrap();
            drop(lock);
            heard
        });
        assert_eq!(stop(&paths), Ok(true));
        assert!(core.join().unwrap().contains("core.stop"));
    }
}
