//! `dispatch-core mcp`: the MCP server an agent runs over stdio.
//!
//! It is a client of the core and keeps no state. On `initialize` it becomes
//! a session: the one whose token it was started with (a program the core
//! started), or a new one it joins as `<client>-<sid>`. Each tool is a core
//! call made as that session. Written by hand: the stdio protocol is four
//! methods, and a library would bring its own schema types beside ours.

mod agents;
mod ask;
mod brief;
mod final_message;
pub mod install;
pub(crate) mod overseer_tools;
mod run_tools;
pub(crate) mod tools;
mod unread;

use std::io::{BufRead, Write};
use std::time::Duration;

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::client::{self, Client};
use crate::lifecycle;
use crate::paths::Paths;

/// The protocol version answered when the client asks for none.
const PROTOCOL: &str = "2025-06-18";

/// The agent's own session key, first non-blank wins.
const KEY_VARS: &[&str] = &[
    "DISPATCH_SESSION_ID",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_SESSION_ID",
    "GEMINI_SESSION_ID",
];

fn session_key() -> Option<String> {
    KEY_VARS
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .map(|k| k.trim().to_owned())
        .find(|k| !k.is_empty())
}

/// Claude Code's transcript of the session this MCP serves:
/// `~/.claude/projects/<folder>/<CLAUDE_CODE_SESSION_ID>.jsonl`, where the
/// folder is the working folder with every other character than a letter or
/// digit made `-`. Found where it already is, else where Claude Code writes it.
fn claude_transcript(cwd: Option<&str>) -> Option<String> {
    let id = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
    let root = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".claude/projects");
    let file = format!("{id}.jsonl");
    let found = std::fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .map(|d| d.path().join(&file))
        .find(|p| p.is_file());
    let path = found.or_else(|| Some(root.join(project_folder(cwd?)).join(&file)))?;
    path.to_str().map(str::to_owned)
}

/// Claude Code's folder name for a working folder.
fn project_folder(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// How often the MCP tells the core it is still here. Its process being
/// alive is how a hand-driven session shows it is present.
fn heartbeat() -> Duration {
    std::env::var("DISPATCH_STALL_AFTER_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(Duration::from_secs(30), |ms| Duration::from_millis(ms / 4))
}

struct Server {
    paths: Paths,
    client: Option<Client>,
    /// The token of the session this MCP joined, if it joined one.
    joined_token: Option<String>,
    /// The client's name from `initialize`, to join again under it.
    client_name: String,
    tools: Vec<tools::Tool>,
}

/// Serve MCP on stdin and stdout until stdin closes.
pub fn run(paths: Paths) {
    let mut server = Server {
        paths,
        client: None,
        joined_token: None,
        client_name: "agent".into(),
        tools: tools::all(),
    };
    let stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout();
    for line in stdin.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            let error = json!({ "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": "not JSON" } });
            let _ = writeln!(stdout, "{error}");
            continue;
        };
        if let Some(answer) = server.handle(&message) {
            let _ = writeln!(stdout, "{answer}");
            let _ = stdout.flush();
        }
    }
    if let Some(client) = &mut server.client
        && client::session_token().is_none()
    {
        // An agent that joined leaves with its MCP; a terminal's session
        // ends with its program instead.
        let _ = client.call("session.leave", &json!({}));
    }
}

impl Server {
    fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id")?.clone();
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        let result = match method {
            "initialize" => self.initialize(params),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.list()),
            "tools/call" => Ok(self.call(params)),
            _ => Err((-32601, format!("no method `{method}`"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, text)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } })
            }
        })
    }

    fn initialize(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let client_name = params["clientInfo"]["name"].as_str().unwrap_or("agent");
        client_name.clone_into(&mut self.client_name);
        let (client, joined) = self
            .connect(client_name)
            .map_err(|err| (-32000, err.message))?;
        self.client = Some(client);
        self.joined_token = joined;
        self.spawn_heartbeat();
        let version = params["protocolVersion"].as_str().unwrap_or(PROTOCOL);
        Ok(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "dispatch-core", "version": kernel::VERSION },
            "instructions": format!(
                "Dispatch connects the agents on this machine. `whoami` says who you are, \
                 `agent_list` who else is here. For work of more than a couple of steps keep \
                 your person's view of it current with `plan_set`, and hand them files they \
                 asked for with `file_share`. {}",
                home::linked::TOLD
            ),
        }))
    }

    /// Reach the core as a session: the one this process was started in,
    /// or a newly joined one.
    fn connect(&self, client_name: &str) -> Result<(Client, Option<String>), RpcError> {
        let mut client = lifecycle::connect_or_start(&self.paths)?;
        let mut token = None;
        if client::session_token().is_none() {
            let cwd = std::env::current_dir()
                .ok()
                .and_then(|d| d.to_str().map(str::to_owned));
            let joined = client.call(
                "session.join",
                &json!({ "client": client_name, "key": session_key(), "cwd": cwd }),
            )?;
            client.call("session.auth", &json!({ "token": joined["token"] }))?;
            token = joined["token"].as_str().map(str::to_owned);
            // Where Claude Code writes this session's transcript, for its Tasks pane.
            // Best effort: a core without the method, or no transcript, changes nothing.
            if let Some(path) = claude_transcript(cwd.as_deref()) {
                let _ = client.call("session.transcript", &json!({ "path": path }));
            }
        }
        Ok((client, token))
    }

    /// A new connection in place of a lost one, as `initialize` made it.
    fn reconnect(&mut self) -> bool {
        let Ok((client, joined)) = self.connect(&self.client_name.clone()) else {
            return false;
        };
        self.client = Some(client);
        if joined.is_some() && joined != self.joined_token {
            self.joined_token = joined;
            self.spawn_heartbeat();
        }
        true
    }

    /// Renew the session's lease while this process lives, on a connection
    /// of its own.
    fn spawn_heartbeat(&self) {
        let paths = self.paths.clone();
        let Some(token) = self.token() else { return };
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(heartbeat());
                let Ok(mut client) = Client::connect(&paths) else {
                    continue;
                };
                if client
                    .call("session.auth", &json!({ "token": token }))
                    .is_err()
                {
                    return;
                }
            }
        });
    }

    fn token(&self) -> Option<String> {
        client::session_token().or_else(|| self.joined_token.clone())
    }

    fn list(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({ "name": t.name, "description": t.description, "inputSchema": t.input_schema })
            })
            .collect();
        json!({ "tools": tools })
    }

    fn call(&mut self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or("");
        let input = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let Some(at) = self.tools.iter().position(|t| t.name == name) else {
            return error_result(&format!("no tool `{name}`"));
        };
        let Some(client) = self.client.as_mut() else {
            return error_result("call initialize first");
        };
        let mut outcome = (self.tools[at].call)(client, input.clone());
        // The core went away (a restart, an update): reach it again, as the
        // same session, and try once more rather than lose every tool.
        if matches!(&outcome, Err(err) if err.kind == kernel::rpc::ErrorKind::Unavailable)
            && self.reconnect()
            && let Some(client) = self.client.as_mut()
        {
            outcome = (self.tools[at].call)(client, input);
        }
        let tool = &self.tools[at];
        let Some(client) = self.client.as_mut() else {
            return error_result("call initialize first");
        };
        match outcome {
            Ok(value) if tool.plain => {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                json!({ "content": [{ "type": "text", "text": text }] })
            }
            Ok(mut value) => {
                // Words written outside this core reach the agent fenced,
                // whichever tool carried them.
                let image = value
                    .as_object_mut()
                    .and_then(|o| o.remove(tools::IMAGE))
                    .map(|i| json!({ "type": "image", "data": i["data"], "mimeType": i["mimeType"] }));
                messages::fence::fence_json(&mut value, &kernel::random_hex(4));
                let mut result = json!({
                    "content": [{ "type": "text", "text": value.to_string() }],
                    "structuredContent": value,
                });
                if let Some(image) = image {
                    result["content"]
                        .as_array_mut()
                        .expect("content is a list")
                        .push(image);
                }
                // Mail waiting is news on every result but the ones that read it.
                if !matches!(name, "whoami" | "inbox_read")
                    && let Ok(waiting) = client.call("message.unread", &json!({}))
                    && let Some(line) = unread::line(&waiting)
                {
                    result["content"]
                        .as_array_mut()
                        .expect("content is a list")
                        .push(json!({ "type": "text", "text": line }));
                    result["_meta"] = json!({ "dispatch/unread": waiting["count"] });
                }
                result
            }
            Err(err) => error_result(&format!("{} {}", err.message, err.hint)),
        }
    }
}

fn error_result(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

/// `dispatch-core mcp hook <client> <event>`: at a turn's end, file the
/// follow-ups in the final message; then print what the agent's hook
/// should show about waiting mail, or nothing.
pub fn hook(paths: &Paths, client_name: &str, event: &str) -> Result<(), RpcError> {
    let mut raw = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut raw);
    let input: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let mut client = lifecycle::connect_or_start(paths)?;
    let params = if client::session_token().is_some() {
        json!({})
    } else {
        let key = input["session_id"]
            .as_str()
            .map(str::to_owned)
            .filter(|k| !k.trim().is_empty())
            .or_else(session_key);
        let Some(key) = key else { return Ok(()) };
        json!({ "session": sessions::join::session_name(client_name, &key) })
    };
    if matches!(event, "Stop" | "AfterAgent")
        && let Some(text) =
            final_message::final_message(&input, |p| std::fs::read_to_string(p).ok())
    {
        let mut capture = params.clone();
        capture["text"] = Value::from(text);
        // Filing follow-ups never holds up the turn's end.
        let _ = client.call("followup.capture", &capture);
    }
    let Ok(waiting) = client.call("message.unread", &params) else {
        return Ok(());
    };
    if let Some(out) = unread::hook_output(client_name, event, &input, &waiting) {
        println!("{out}");
    }
    Ok(())
}

#[cfg(test)]
mod transcript_tests {
    #[test]
    fn claude_codes_project_folder_replaces_everything_but_letters_and_digits() {
        assert_eq!(
            super::project_folder("/Users/me/Sites/dispatch/.claude/worktrees/x-1"),
            "-Users-me-Sites-dispatch--claude-worktrees-x-1"
        );
    }
}
