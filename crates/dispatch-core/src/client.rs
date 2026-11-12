//! A blocking client for the CLI: one connection, calls in turn.

use std::io::{BufRead, BufReader, Write};

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::platform;

#[derive(Debug)]
pub struct Client {
    reader: BufReader<platform::Stream>,
    writer: platform::Stream,
    next_id: i64,
}

fn lost(err: &std::io::Error) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("lost the core: {err}"))
}

impl Client {
    /// Connect to the session's running core.
    pub fn connect(paths: &Paths) -> Result<Client, RpcError> {
        let stream = platform::connect(&paths.socket)?;
        let writer = stream.try_clone().map_err(|e| lost(&e))?;
        let mut client = Client {
            reader: BufReader::new(stream),
            writer,
            next_id: 0,
        };
        if let Some((method, token)) = credentials(paths) {
            client.call(method, &json!({ "token": token }))?;
        }
        Ok(client)
    }

    /// Call a method and wait for its answer, skipping notifications.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.writer, "{request}").map_err(|e| lost(&e))?;
        loop {
            let message = self.next_message()?;
            if message["id"] != id {
                continue;
            }
            return match message.get("error") {
                Some(error) => Err(RpcError::from_json(error)),
                None => Ok(message["result"].clone()),
            };
        }
    }

    /// The next message from the core: an answer or a notification.
    pub fn next_message(&mut self) -> Result<Value, RpcError> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).map_err(|e| lost(&e))?;
        if read == 0 {
            return Err(RpcError::new(
                ErrorKind::Unavailable,
                "the core closed the connection",
            ));
        }
        serde_json::from_str(&line)
            .map_err(|err| RpcError::internal(format!("the core sent bad JSON: {err}")))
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
