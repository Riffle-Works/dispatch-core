//! A blocking client for the CLI: one connection, calls in turn.
//!
//! A call that hears nothing for a while asks the core, over a second
//! connection, whether it still answers. A core that answers is busy with
//! the call, and the call keeps waiting; one that does not is reported as
//! not answering, so a hung core never hangs every command.

use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::commands::BIN;
use crate::paths::Paths;
use crate::platform;

/// How long a call waits for a word from the core by default.
pub const DEFAULT_PATIENCE: Duration = Duration::from_secs(15);
/// Seconds a call waits for the core before checking on it; `0` waits forever.
pub const PATIENCE_ENV: &str = "DISPATCH_CALL_TIMEOUT";

#[derive(Debug)]
pub struct Client {
    reader: BufReader<platform::Stream>,
    writer: platform::Stream,
    next_id: i64,
    /// A line read in part before a wait ran out.
    partial: String,
    paths: Paths,
    patience: Option<Duration>,
    /// Whether silence is checked on over a second connection (not for that
    /// connection itself).
    probes: bool,
}

/// Why no answer came.
enum Missing {
    /// Nothing arrived in time.
    Silence,
    /// The connection ended first.
    Lost(RpcError),
    Failed(RpcError),
}

impl From<RpcError> for Missing {
    fn from(err: RpcError) -> Missing {
        Missing::Failed(err)
    }
}

fn lost(err: &std::io::Error) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("lost the core: {err}"))
}

fn dropped(err: &std::io::Error) -> Missing {
    Missing::Lost(lost(err))
}

/// How long to wait for a word from the core before checking on it, from
/// `DISPATCH_CALL_TIMEOUT` (whole seconds; `0` never checks).
pub fn patience(raw: Option<&str>) -> Result<Option<Duration>, RpcError> {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return Ok(Some(DEFAULT_PATIENCE));
    };
    match raw.parse::<u64>() {
        Ok(0) => Ok(None),
        Ok(secs) => Ok(Some(Duration::from_secs(secs))),
        Err(_) => Err(RpcError::invalid_params(format!(
            "{PATIENCE_ENV} is `{raw}`, not a whole number of seconds"
        ))),
    }
}

/// How long one call may go unanswered before the core is checked on: the
/// patience plus any wait the call asks the core to hold it for
/// (`waitMs`, `timeoutMs`), so a long poll is never cut short.
pub fn call_patience(patience: Option<Duration>, params: &Value) -> Option<Duration> {
    let held = ["waitMs", "timeoutMs"]
        .iter()
        .filter_map(|k| params.get(*k).and_then(Value::as_u64))
        .max()
        .unwrap_or(0);
    patience.map(|p| p + Duration::from_millis(held))
}

/// The error for a core that did not answer.
pub fn not_answering(paths: &Paths, waited: Duration, pid: Option<&str>) -> RpcError {
    let who = pid.map_or_else(String::new, |pid| format!(" (process {pid})"));
    RpcError::new(
        ErrorKind::Unavailable,
        format!(
            "the core for session `{}`{who} is not responding: no answer in {}s",
            paths.session,
            waited.as_secs()
        ),
    )
    .hint(format!(
        "Run `{BIN} core restart`. If that hangs too, end the core's process{who}, \
         then any command starts a new one. Its log: {}. \
         {PATIENCE_ENV} sets the wait in seconds.",
        paths.log.display()
    ))
}

impl Client {
    /// Connect to the session's running core and prove who we are.
    pub fn connect(paths: &Paths) -> Result<Client, RpcError> {
        Client::open(paths)?.authenticated()
    }

    /// Connect to the session's core without proving who we are yet.
    /// `unavailable` only when nothing listens on its socket.
    pub fn open(paths: &Paths) -> Result<Client, RpcError> {
        let patience = patience(std::env::var(PATIENCE_ENV).ok().as_deref())?;
        Client::open_with(paths, patience, true)
    }

    fn open_with(
        paths: &Paths,
        patience: Option<Duration>,
        probes: bool,
    ) -> Result<Client, RpcError> {
        let stream = platform::connect(&paths.socket)?;
        let writer = stream.try_clone().map_err(|e| lost(&e))?;
        Ok(Client {
            reader: BufReader::new(stream),
            writer,
            next_id: 0,
            partial: String::new(),
            paths: paths.clone(),
            patience,
            probes,
        })
    }

    /// Prove who we are, with the credentials this process has.
    pub fn authenticated(mut self) -> Result<Client, RpcError> {
        if let Some((method, token)) = credentials(&self.paths) {
            self.call(method, &json!({ "token": token }))?;
        }
        Ok(self)
    }

    /// Call a method and wait for its answer, skipping notifications.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        let patience = call_patience(self.patience, params);
        self.exchange(method, params, patience)
            .map_err(|missing| self.explain(missing, patience))
    }

    /// Ask the core to stop. A stopping core may be gone before its answer
    /// is here, so a connection that ends instead means it heard.
    pub fn stop(&mut self) -> Result<(), RpcError> {
        match self.exchange("core.stop", &json!({}), self.patience) {
            Ok(_) | Err(Missing::Lost(_)) => Ok(()),
            Err(missing) => Err(self.explain(missing, self.patience)),
        }
    }

    fn explain(&self, missing: Missing, patience: Option<Duration>) -> RpcError {
        match missing {
            Missing::Failed(err) | Missing::Lost(err) => err,
            Missing::Silence => {
                let waited = patience.unwrap_or_default();
                let pid = std::fs::read_to_string(&self.paths.pid).ok();
                not_answering(&self.paths, waited, pid.as_deref().map(str::trim))
            }
        }
    }

    /// One call; silence only once the core does not answer a check either.
    fn exchange(
        &mut self,
        method: &str,
        params: &Value,
        patience: Option<Duration>,
    ) -> Result<Value, Missing> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.writer, "{request}").map_err(|e| dropped(&e))?;
        self.reader
            .get_ref()
            .set_read_timeout(patience)
            .map_err(|e| dropped(&e))?;
        loop {
            let message = match self.read_message() {
                Err(Missing::Silence) if self.probes && core_answers(&self.paths, patience) => {
                    continue;
                }
                read => read?,
            };
            if message["id"] != id {
                continue;
            }
            return match message.get("error") {
                Some(error) => Err(RpcError::from_json(error).into()),
                None => Ok(message["result"].clone()),
            };
        }
    }

    /// The next message from the core: an answer or a notification. Waits
    /// as long as it takes: a stream of notifications may be quiet.
    pub fn next_message(&mut self) -> Result<Value, RpcError> {
        self.reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(|e| lost(&e))?;
        match self.read_message() {
            Ok(message) => Ok(message),
            Err(Missing::Failed(err) | Missing::Lost(err)) => Err(err),
            Err(Missing::Silence) => Err(RpcError::new(
                ErrorKind::Unavailable,
                "the core stopped answering",
            )),
        }
    }

    fn read_message(&mut self) -> Result<Value, Missing> {
        let read = match self.reader.read_line(&mut self.partial) {
            Ok(read) => read,
            Err(err) if is_timeout(&err) => return Err(Missing::Silence),
            Err(err) => return Err(dropped(&err)),
        };
        let line = std::mem::take(&mut self.partial);
        if read == 0 {
            return Err(Missing::Lost(RpcError::new(
                ErrorKind::Unavailable,
                "the core closed the connection",
            )));
        }
        serde_json::from_str(&line)
            .map_err(|err| RpcError::internal(format!("the core sent bad JSON: {err}")).into())
    }
}

fn is_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Whether the core answers `core.status` on a connection of its own
/// within `patience`. Any answer counts, a refusal too: the core is alive.
fn core_answers(paths: &Paths, patience: Option<Duration>) -> bool {
    let Ok(mut probe) = Client::open_with(paths, patience, false) else {
        return false;
    };
    if let Some((method, token)) = credentials(paths) {
        match probe.exchange(method, &json!({ "token": token }), patience) {
            Ok(_) => {}
            Err(Missing::Silence | Missing::Lost(_)) => return false,
            Err(Missing::Failed(_)) => return true,
        }
    }
    match probe.exchange("core.status", &json!({}), patience) {
        Ok(_) | Err(Missing::Failed(_)) => true,
        Err(Missing::Silence | Missing::Lost(_)) => false,
    }
}

/// The token of the session this process runs in, when the core started it:
/// every call is then that session's, never the operator's.
pub fn session_token() -> Option<String> {
    std::env::var(sessions::tokens::TOKEN_ENV)
        .ok()
        .filter(|t| !t.trim().is_empty())
}

/// How this process proves who it is: its session's token when the core
/// started it, else the operator token from the core's state directory.
/// `None` when it has neither; calls are then refused. Inside a session it
/// never falls back to the operator token (an advisory guard: a program
/// running as the operator's user can still read that file).
pub fn credentials(paths: &Paths) -> Option<(&'static str, String)> {
    if let Some(token) = session_token() {
        return Some(("session.auth", token));
    }
    if in_session() {
        return None;
    }
    let token = std::fs::read_to_string(&paths.operator_token).ok()?;
    Some(("core.auth", token.trim().to_owned()))
}

/// Whether a holder started this process (or an ancestor of it).
pub fn in_session() -> bool {
    std::env::var(terminals::holder::IN_SESSION_ENV).is_ok_and(|v| v == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patience_defaults_to_fifteen_seconds_and_zero_means_never() {
        assert_eq!(patience(None).unwrap(), Some(DEFAULT_PATIENCE));
        assert_eq!(patience(Some(" ")).unwrap(), Some(DEFAULT_PATIENCE));
        assert_eq!(patience(Some("3")).unwrap(), Some(Duration::from_secs(3)));
        assert_eq!(patience(Some("0")).unwrap(), None);
        let err = patience(Some("soon")).unwrap_err();
        assert!(err.message.contains("`soon`"), "{}", err.message);
    }

    #[test]
    fn a_long_poll_waits_its_own_time_on_top() {
        let p = Some(Duration::from_secs(15));
        assert_eq!(call_patience(p, &json!({})), p);
        assert_eq!(
            call_patience(p, &json!({ "waitMs": 30_000 })),
            Some(Duration::from_secs(45))
        );
        assert_eq!(
            call_patience(p, &json!({ "timeoutMs": 50_000 })),
            Some(Duration::from_secs(65))
        );
        assert_eq!(call_patience(None, &json!({ "waitMs": 1 })), None);
    }

    #[test]
    fn not_answering_says_so_and_how_to_restart() {
        let paths = Paths::new(std::path::Path::new("/h"), "s").unwrap();
        let err = not_answering(&paths, Duration::from_secs(15), Some("42"));
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert!(err.message.contains("not responding"), "{}", err.message);
        assert!(err.message.contains("process 42"), "{}", err.message);
        assert!(err.hint.contains("core restart"), "{}", err.hint);
    }
}
