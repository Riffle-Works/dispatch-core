//! Session tokens: what a session presents to act as itself and nothing
//! more. A token is minted for each program the core starts and handed to it
//! as `DISPATCH_SESSION_TOKEN`; the database keeps only its hash.

use kernel::methods::Caller;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::Sessions;
use crate::store::{self, Observed, Session};

/// The environment variable a session's token travels in.
pub const TOKEN_ENV: &str = "DISPATCH_SESSION_TOKEN";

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
