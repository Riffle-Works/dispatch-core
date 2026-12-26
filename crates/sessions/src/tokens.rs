//! Session tokens: what a session presents to act as itself and nothing
//! more. A token is minted for each program the core starts and handed to it
//! as `DISPATCH_SESSION_TOKEN`; the database keeps only its hash.

use std::time::{Duration, Instant};

use kernel::methods::Caller;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::Sessions;
use crate::store::{self, Observed, Session};

/// The environment variable a session's token travels in.
pub const TOKEN_ENV: &str = "DISPATCH_SESSION_TOKEN";

/// How long a program's first call may wait for the core to record the
/// program's start: as long as a terminal's holder may take to answer.
const START_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(5);

/// A fresh token and its hash.
pub fn mint() -> (String, String) {
    let token = format!("dst_{}", kernel::random_hex(32));
    let hash = hash(&token);
    (token, hash)
}

pub fn hash(token: &str) -> String {
    use std::fmt::Write as _;
    Sha256::digest(token.as_bytes())
        .iter()
        .fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

pub fn forbidden(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Forbidden, message)
}

impl Sessions {
    /// Wait while `token` is one minted for a program whose start the core
    /// has not recorded yet. The program runs before that, so its first
    /// command could come first and be refused as unknown. Any other token
    /// waits for nothing. Not to be called with the store held: recording
    /// the start needs it.
    pub(crate) fn wait_for_start(&self, token: &str) {
        let hash = hash(token);
        let starting = || self.pending().values().any(|h| *h == hash);
        if !starting() {
            return;
        }
        let deadline = Instant::now() + START_WAIT;
        terminals::blocking(|| {
            while starting() && Instant::now() < deadline {
                std::thread::sleep(POLL);
            }
        });
    }

    /// The session a token belongs to, with its row number. Refused when the
    /// token is unknown or its session ended.
    pub fn authenticate(&self, conn: &Connection, token: &str) -> Result<(i64, Session), RpcError> {
        let (n, id) = store::by_token_hash(conn, &hash(token))?
            .ok_or_else(|| forbidden("that session token is not known here"))?;
        let session = self.reader.find(conn, &id)?;
        if session.observed == Some(Observed::Ended) {
            return Err(forbidden(format!("session `{id}` has ended")));
        }
        self.touch(&id);
        Ok((n, session))
    }

    /// The calling session, or `None` for the operator. A call is a sign of
    /// life, so it renews the session's lease.
    pub fn caller(&self, conn: &Connection, caller: Caller) -> Result<Option<Session>, RpcError> {
        let Some(n) = caller.session_row() else {
            return Ok(None);
        };
        let id = store::id_of_row(conn, n)?
            .ok_or_else(|| forbidden("this connection's session is gone"))?;
        self.touch(&id);
        self.reader.find(conn, &id).map(Some)
    }

    /// Resolve the session a call is about: the caller's own when it is a
    /// session (naming another is refused), or the one the operator names.
    pub fn target(
        &self,
        conn: &Connection,
        caller: Caller,
        named: Option<&str>,
    ) -> Result<Session, RpcError> {
        if let Some(key) = named
            && let Some(theirs) = self
                .teammates(conn)?
                .into_iter()
                .find(|s| s.id == key || s.address == key)
        {
            return Err(forbidden(format!(
                "session `{}` runs on machine `{}`; only its own core can act on it",
                theirs.id,
                theirs.machine.unwrap_or_default()
            )));
        }
        match (self.caller(conn, caller)?, named) {
            (Some(me), None) => Ok(me),
            (Some(me), Some(key)) => {
                let other = self.reader.find(conn, key)?;
                if other.id == me.id {
                    Ok(me)
                } else {
                    Err(forbidden(format!(
                        "session `{}` may not act on session `{}`",
                        me.id, other.id
                    )))
                }
            }
            (None, Some(key)) => self.reader.find(conn, key),
            (None, None) => Err(RpcError::invalid_params("name a session")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use terminals::observe::Observer;

    use super::*;

    #[test]
    fn a_programs_first_call_waits_until_its_start_is_recorded() {
        let sessions = Sessions::new("operator".into(), Duration::from_mins(1));
        let env = sessions.prepare("t1");
        let (_, token) = &env[0];
        let recorded = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                recorded.store(true, Ordering::SeqCst);
                sessions.pending().remove("t1");
            });
            sessions.wait_for_start(token);
            assert!(recorded.load(Ordering::SeqCst), "it did not wait");
        });
    }

    #[test]
    fn a_token_the_core_never_minted_waits_for_nothing() {
        let sessions = Sessions::new("operator".into(), Duration::from_mins(1));
        let _starting = sessions.prepare("t1");
        let asked = Instant::now();
        sessions.wait_for_start("dst_unknown");
        assert!(asked.elapsed() < Duration::from_secs(5));
    }
}
