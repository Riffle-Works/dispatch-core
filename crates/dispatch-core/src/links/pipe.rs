//! A pipe to another core or a Dispatch server, carrying the API one message
//! at a time: a program (usually `ssh host dispatch-core connect`) whose
//! stdin and stdout carry one message per line, or a WebSocket to a
//! server's `/link` whose text frames each carry one message.

use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::roster::Held;

/// How long one call may take before the pipe is treated as broken.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait when a server says it had too many messages. It lets
/// 50 a second through, so a wait buys many calls.
const SLOW_DOWN: Duration = Duration::from_secs(1);

/// How often one call waits like that before its caller hears of it.
const SLOW_DOWNS: u32 = 10;

/// How long opening a WebSocket may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A program whose stdin and stdout carry one message per line.
#[derive(Debug)]
struct Program {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

/// What carries the messages.
#[derive(Debug)]
enum Carrier {
    Program(Box<Program>),
    Socket(Box<Socket>),
}

#[derive(Debug)]
pub struct Pipe {
    carrier: Carrier,
    next_id: i64,
    /// Whether the other side may take several changes in one call: until
    /// it says it has no such method.
    pub takes_many: bool,
    /// The device lists it sent, so an unchanged one is not sent again.
    pub held: Held,
}

fn down(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

/// The link's address for a server's: `https://x` becomes `wss://x/link`
/// and `http://x` (a server on this machine, or behind a local proxy)
/// becomes `ws://x/link`.
pub fn link_url(server: &str) -> Result<String, RpcError> {
    let server = server.trim_end_matches('/');
    let ws = if let Some(rest) = server.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = server.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(
            RpcError::invalid_params(format!("`{server}` is not an http(s) address"))
                .hint("Give the server's address, such as https://app.dispatch.foo."),
        );
    };
    Ok(format!("{ws}/link"))
}

/// Why opening a WebSocket failed, as `machine list` shows it.
fn ws_error(server: &str, err: &tungstenite::Error) -> RpcError {
    match err {
        tungstenite::Error::Http(res) if res.status() == 401 => down(format!(
            "the server refused this device: sign this core in again with \
             `dispatch-core server login {server}`"
        )),
        tungstenite::Error::Http(res) => {
            down(format!("the server answered {} to the link", res.status()))
        }
        other => down(format!("reach the server: {other}")),
    }
}

impl Pipe {
    /// Start the pipe's program.
    pub fn open(argv: &[String]) -> Result<Pipe, RpcError> {
        let (program, rest) = argv
            .split_first()
            .ok_or_else(|| down("the machine has no command"))?;
        let mut child = Command::new(program)
            .args(rest)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| down(format!("start `{program}`: {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| down("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| down("no stdout"))?;
        Ok(Pipe {
            carrier: Carrier::Program(Box::new(Program {
                _child: child,
                stdin,
                lines: BufReader::new(stdout).lines(),
            })),
            next_id: 0,
            takes_many: true,
            held: Held::default(),
        })
    }

    /// Open a WebSocket to a server's link, signed in with this device's
    /// token. A `401` means the device was signed out or removed.
    pub async fn open_ws(server: &str, token: &str) -> Result<Pipe, RpcError> {
        let mut request = link_url(server)?
            .into_client_request()
            .map_err(|e| down(format!("the server's address: {e}")))?;
        let auth = format!("Bearer {token}")
            .parse()
            .map_err(|_| down("the device token is not a header value"))?;
        request.headers_mut().insert("authorization", auth);
        let (socket, _) =
            tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request))
                .await
                .map_err(|_| down("the server did not answer"))?
                .map_err(|e| ws_error(server, &e))?;
        Ok(Pipe {
            carrier: Carrier::Socket(Box::new(socket)),
            next_id: 0,
            takes_many: true,
            held: Held::default(),
        })
    }

    async fn send(&mut self, text: String) -> Result<(), RpcError> {
        match &mut self.carrier {
            Carrier::Program(program) => {
                let stdin = &mut program.stdin;
                let sent = async {
                    stdin.write_all(format!("{text}\n").as_bytes()).await?;
                    stdin.flush().await
                };
                sent.await
                    .map_err(|e| down(format!("the pipe closed: {e}")))
            }
            Carrier::Socket(socket) => socket
                .send(Message::text(text))
                .await
                .map_err(|e| down(format!("the server closed the link: {e}"))),
        }
    }

    /// The next message's text; `None` for a frame that carries none.
    async fn receive(&mut self) -> Result<Option<String>, RpcError> {
        match &mut self.carrier {
            Carrier::Program(program) => match program.lines.next_line().await {
                Ok(Some(line)) => Ok(Some(line)),
                Ok(None) => Err(down("the other core closed the pipe")),
                Err(e) => Err(down(e.to_string())),
            },
            Carrier::Socket(socket) => match socket.next().await {
                Some(Ok(Message::Text(text))) => Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(bytes))) => {
                    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => Ok(None),
                Some(Ok(Message::Close(_))) | None => Err(down("the server closed the link")),
                Some(Err(e)) => Err(down(format!("the link broke: {e}"))),
            },
        }
    }

    /// Call a method on the other side and wait for its answer. A server
    /// answers `unavailable` only to a message over its limit, which it did
    /// not read further: the call is made again once it takes more.
    /// Reconnecting instead would start over and meet the limit again.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let mut waits = 0;
        loop {
            let answer = self.ask(method, &params).await?;
            let Some(error) = answer.get("error") else {
                return Ok(answer["result"].clone());
            };
            let error = RpcError::from_json(error);
            let over_limit =
                error.kind == ErrorKind::Unavailable && matches!(self.carrier, Carrier::Socket(_));
            if !over_limit || waits == SLOW_DOWNS {
                return Err(error);
            }
            waits += 1;
            tokio::time::sleep(SLOW_DOWN).await;
        }
    }

    /// Send one request and wait for its whole response. Messages that are
    /// not JSON (a login banner) and notifications are skipped.
    async fn ask(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(request.to_string()).await?;
        tokio::time::timeout(CALL_TIMEOUT, async {
            loop {
                let Some(text) = self.receive().await? else {
                    continue;
                };
                let Ok(message) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if message["id"] == id {
                    return Ok::<Value, RpcError>(message);
                }
            }
        })
        .await
        .map_err(|_| {
            down(format!(
                "`{method}` took longer than {}s",
                CALL_TIMEOUT.as_secs()
            ))
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_url_follows_the_scheme() {
        assert_eq!(
            link_url("https://app.dispatch.foo/").unwrap(),
            "wss://app.dispatch.foo/link"
        );
        assert_eq!(
            link_url("http://127.0.0.1:9").unwrap(),
            "ws://127.0.0.1:9/link"
        );
        assert!(link_url("ftp://x").is_err());
        assert!(link_url("app.dispatch.foo").is_err());
    }
}
