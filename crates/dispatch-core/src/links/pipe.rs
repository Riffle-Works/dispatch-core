//! A pipe to another core: a program (usually `ssh host dispatch-core
//! connect`) whose stdin and stdout carry the API one line per message.

use std::process::Stdio;
use std::time::Duration;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How long one call may take before the pipe is treated as broken.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Pipe {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: i64,
}

fn down(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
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
            _child: child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            next_id: 0,
        })
    }

    /// Call a method on the other core and wait for its answer. Lines that
    /// are not JSON (a login banner) and notifications are skipped.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let send = async {
            self.stdin
                .write_all(format!("{request}\n").as_bytes())
                .await?;
            self.stdin.flush().await
        };
        send.await
            .map_err(|e| down(format!("the pipe closed: {e}")))?;
        let answer = tokio::time::timeout(CALL_TIMEOUT, async {
            loop {
                let Some(line) = self
                    .lines
                    .next_line()
                    .await
                    .map_err(|e| down(e.to_string()))?
                else {
                    return Err(down("the other core closed the pipe"));
                };
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if message["id"] == id {
                    return Ok(message);
                }
            }
        })
        .await
        .map_err(|_| {
            down(format!(
                "`{method}` took longer than {}s",
                CALL_TIMEOUT.as_secs()
            ))
        })??;
        match answer.get("error") {
            Some(error) => Err(RpcError::from_json(error)),
            None => Ok(answer["result"].clone()),
        }
    }
}
