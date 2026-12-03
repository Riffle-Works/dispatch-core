//! One client connection, whatever carries it.
//!
//! A connection receives wire messages, answers each in order, and forwards
//! the events of an `events.subscribe` after its answer. The line binding
//! (socket, stdio) and the WebSocket binding both drive this one type, so the
//! same request gets the same answer over each.

use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::Kernel;
use crate::events::{StreamSlot, forward};
use crate::methods::Caller;

/// Lines a connection may have queued for its client before the core waits.
/// A subscriber stalled longer than this is sent `missed`.
const OUTBOX: usize = 256;

/// A live connection's state.
#[derive(Debug)]
pub struct Connection {
    kernel: Arc<Kernel>,
    caller: Caller,
    out: mpsc::Sender<String>,
    slot: StreamSlot,
    forwarder: Option<JoinHandle<()>>,
    /// Streams methods started, such as attached terminals.
    streams: Vec<JoinHandle<()>>,
    plain_ids: i64,
}

impl Connection {
    /// A connection whose outgoing messages go to `out`.
    pub fn new(kernel: Arc<Kernel>, caller: Caller, out: mpsc::Sender<String>) -> Self {
        Connection {
            kernel,
            caller,
            out,
            slot: StreamSlot::default(),
            forwarder: None,
            streams: Vec::new(),
            plain_ids: 0,
        }
    }

    /// Handle one incoming message. Returns `false` once the client is gone.
    pub async fn receive(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return true;
        }
        let expanded;
        let text = if text.starts_with('{') {
            text
        } else {
            self.plain_ids += 1;
            expanded = expand_plain(text, self.plain_ids);
            &expanded
        };
        // Handlers are synchronous and may wait (on the store, a disk, a
        // person). Off the async worker, a wait holds this connection only:
        // tasks queued behind it on that worker move to another thread.
        let answer = crate::blocking(|| self.kernel.handle(self.caller, text, Some(&self.slot)));
        if let Some(answer) = answer
            && self.out.send(answer.to_string()).await.is_err()
        {
            return false;
        }
        if let Some(sub) = self.slot.take() {
            if let Some(old) = self.forwarder.take() {
                old.abort();
            }
            let heartbeat = self.kernel.config().heartbeat;
            self.forwarder = Some(tokio::spawn(forward(sub, self.out.clone(), heartbeat)));
        }
        if let Some(caller) = self.slot.take_caller() {
            self.caller = caller;
        }
        let tasks = self.slot.take_tasks();
        if !tasks.is_empty() {
            self.streams.retain(|s| !s.is_finished());
            for task in tasks {
                self.streams.push(tokio::spawn(task(self.out.clone())));
            }
        }
        true
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(forwarder) = self.forwarder.take() {
            forwarder.abort();
        }
        for stream in self.streams.drain(..) {
            stream.abort();
        }
    }
}

impl Connection {
    /// Answer a message that is not even text with a parse error.
    pub async fn refuse_unreadable(&mut self) -> bool {
        let error = crate::rpc::RpcError::new(crate::rpc::ErrorKind::Parse, "not UTF-8 text");
        self.out
            .send(crate::rpc::response_err(None, &error).to_string())
            .await
            .is_ok()
    }
}

/// Plain line mode: `project.list` or `project.add {"path":"."}` typed by
/// hand becomes a full request numbered `n`.
pub fn expand_plain(line: &str, n: i64) -> String {
    let (method, params) = match line.split_once(char::is_whitespace) {
        Some((method, rest)) => (method, rest.trim()),
        None => (line, ""),
    };
    let params: Value = if params.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        // Leave bad JSON for the parser to report as a parse error.
        match serde_json::from_str(params) {
            Ok(value) => value,
            Err(_) => return params.to_owned(),
        }
    };
    serde_json::json!({ "jsonrpc": "2.0", "id": n, "method": method, "params": params }).to_string()
}

/// Serve one connection that carries one JSON message per line, until the
/// client closes it.
pub async fn serve_lines<R, W>(kernel: Arc<Kernel>, caller: Caller, reader: R, writer: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, rx) = mpsc::channel(OUTBOX);
    let writer = tokio::spawn(write_lines(rx, writer));
    let mut conn = Connection::new(kernel, caller, out);
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !conn.receive(&line).await {
            break;
        }
    }
    drop(conn);
    let _ = writer.await;
}

/// Write each queued message as one line, until every sender is gone or the
/// client stops accepting.
async fn write_lines<W: AsyncWrite + Unpin>(mut rx: mpsc::Receiver<String>, mut writer: W) {
    while let Some(mut line) = rx.recv().await {
        line.push('\n');
        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
    let _ = writer.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_lines_become_requests() {
        let req: Value = serde_json::from_str(&expand_plain("events.subscribe", 3)).unwrap();
        assert_eq!(req["id"], 3);
        assert_eq!(req["method"], "events.subscribe");
        assert_eq!(req["params"], serde_json::json!({}));
        let req: Value = serde_json::from_str(&expand_plain(r#"x.y {"a":1}"#, 4)).unwrap();
        assert_eq!(req["params"]["a"], 1);
    }

    #[test]
    fn plain_lines_with_bad_json_stay_bad() {
        assert!(crate::rpc::parse_request(&expand_plain("x.y {oops", 1)).is_err());
    }
}
