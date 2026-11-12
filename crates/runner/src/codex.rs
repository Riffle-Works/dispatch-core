//! Codex through `codex app-server`: JSON-RPC over stdio, one JSON object a
//! line, no `jsonrpc` field. The client starts a thread (or resumes one),
//! starts a turn with the prompt, follows item notifications, and answers
//! the server's approval requests. Method names and shapes are from the
//! schema `codex app-server generate-json-schema` writes (codex 0.163).

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::model::Mode;
use crate::protocol::{Out, brief};

/// The argv that starts the app server on stdio.
pub fn argv(program: &str) -> Vec<String> {
    vec![program.to_owned(), "app-server".into()]
}

/// How one Codex phase starts.
#[derive(Debug, Clone)]
pub struct Start {
    pub cwd: String,
    /// This program, `dispatch-core`, for the MCP server.
    pub exe: String,
    pub mode: Mode,
    pub prompt: String,
    pub resume: Option<String>,
    pub model: Option<String>,
    /// A review phase: read-only, and nothing asked.
    pub review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Req {
    Initialize,
    Thread,
    Turn,
}

/// One Codex phase's client state.
#[derive(Debug)]
pub struct Codex {
    start: Start,
    next_id: u64,
    pending: HashMap<u64, Req>,
    thread: Option<String>,
    /// Paths each file-change item writes, from its `item/started`: the
    /// approval request itself names none.
    edits: HashMap<String, Vec<String>>,
    last_message: Option<String>,
    turns: u32,
}

fn send(msg: &Value) -> Out {
    Out::Send(msg.to_string())
}

impl Codex {
    pub fn new(start: Start) -> Codex {
        Codex {
            start,
            next_id: 0,
            pending: HashMap::new(),
            thread: None,
            edits: HashMap::new(),
            last_message: None,
            turns: 0,
        }
    }

    fn request(&mut self, kind: Req, method: &str, params: &Value) -> Out {
        self.next_id += 1;
        self.pending.insert(self.next_id, kind);
        send(&json!({ "id": self.next_id, "method": method, "params": params }))
    }

    /// The first message: `initialize`.
    pub fn begin(&mut self) -> Vec<Out> {
        let params = json!({
            "clientInfo": { "name": "dispatch", "title": "Dispatch", "version": kernel::VERSION },
            "capabilities": null,
        });
        vec![self.request(Req::Initialize, "initialize", &params)]
    }

    fn thread_params(&self) -> Value {
        let (policy, sandbox) = match (self.start.review, self.start.mode) {
            (true, _) => ("never", "read-only"),
            (false, Mode::BypassPermissions) => ("untrusted", "danger-full-access"),
            (false, _) => ("untrusted", "workspace-write"),
        };
        let mut params = json!({
            "cwd": self.start.cwd,
            "approvalPolicy": policy,
            "sandbox": sandbox,
            "config": { "mcp_servers": { "dispatch": { "command": self.start.exe, "args": ["mcp"] } } },
        });
        if let Some(model) = &self.start.model {
            params["model"] = Value::from(model.clone());
        }
        if let Some(id) = &self.start.resume {
            params["threadId"] = Value::from(id.clone());
        }
        params
    }

    /// The answer to an approval request, keyed by its id.
    pub fn answer(id: &Value, allow: bool) -> String {
        let decision = if allow { "accept" } else { "decline" };
        json!({ "id": id, "result": { "decision": decision } }).to_string()
    }

    /// What one line from the app server means.
    pub fn on_line(&mut self, line: &str) -> Vec<Out> {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        let method = msg["method"].as_str();
        match (msg.get("id"), method) {
            (Some(id), Some(method)) => self.server_request(id, method, &msg["params"]),
            (Some(id), None) => self.response(id, &msg),
            (None, Some(method)) => self.notification(method, &msg["params"]),
            (None, None) => Vec::new(),
        }
    }

    fn response(&mut self, id: &Value, msg: &Value) -> Vec<Out> {
        let Some(kind) = id.as_u64().and_then(|n| self.pending.remove(&n)) else {
            return Vec::new();
        };
        if let Some(err) = msg.get("error") {
            return vec![Out::Done {
                ok: false,
                result: None,
                error: Some(format!(
                    "Codex refused {kind:?}: {}",
                    err["message"].as_str().unwrap_or("?")
                )),
            }];
        }
        let result = &msg["result"];
        match kind {
            Req::Initialize => {
                let method = if self.start.resume.is_some() {
                    "thread/resume"
                } else {
                    "thread/start"
                };
                let params = self.thread_params();
                vec![
                    send(&json!({ "method": "initialized" })),
                    self.request(Req::Thread, method, &params),
                ]
            }
            Req::Thread => {
                let Some(thread) = result["thread"]["id"].as_str().map(str::to_owned) else {
                    return vec![Out::Done {
                        ok: false,
                        result: None,
                        error: Some("Codex returned no thread id".into()),
                    }];
                };
                self.thread = Some(thread.clone());
                let input = json!([{ "type": "text", "text": self.start.prompt }]);
                let turn = self.request(
                    Req::Turn,
                    "turn/start",
                    &json!({ "threadId": thread, "input": input }),
                );
                vec![
                    Out::Session(thread),
                    Out::Entry {
                        kind: "system",
                        text: "Codex started".into(),
                    },
                    turn,
                ]
            }
            Req::Turn => Vec::new(),
        }
    }

    fn server_request(&mut self, id: &Value, method: &str, params: &Value) -> Vec<Out> {
        match method {
            "item/commandExecution/requestApproval" => vec![Out::Ask {
                id: id.clone(),
                tool: "codex.commandExecution".into(),
                input: json!({ "command": params["command"], "cwd": params["cwd"], "reason": params["reason"] }),
            }],
            "item/fileChange/requestApproval" => {
                let item = params["itemId"].as_str().unwrap_or_default();
                let mut paths = self.edits.get(item).cloned().unwrap_or_default();
                if let Some(root) = params["grantRoot"].as_str() {
                    paths.push(root.to_owned());
                }
                vec![Out::Ask {
                    id: id.clone(),
                    tool: "codex.fileChange".into(),
                    input: json!({ "paths": paths, "reason": params["reason"] }),
                }]
            }
            // Unknown requests are refused so Codex is never left waiting.
            other => vec![send(&json!({ "id": id, "error": {
                "code": -32601, "message": format!("Dispatch does not handle `{other}`") } }))],
        }
    }

    fn notification(&mut self, method: &str, params: &Value) -> Vec<Out> {
        match method {
            "item/started" => {
                let item = &params["item"];
                if item["type"] == "fileChange"
                    && let Some(id) = item["id"].as_str()
                {
                    let paths = item["changes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|c| [c["path"].as_str(), c["kind"]["move_path"].as_str()])
                        .flatten()
                        .map(str::to_owned)
                        .collect();
                    self.edits.insert(id.to_owned(), paths);
                }
                Vec::new()
            }
            "item/completed" => self.completed(&params["item"]),
            // `total` sums every call in the thread; `last` is the latest
            // call alone, whose input (cached input included) is the
            // context's size.
            "thread/tokenUsage/updated" => vec![Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: params["tokenUsage"]["last"]["inputTokens"].as_u64(),
            }],
            "turn/completed" => {
                self.turns += 1;
                let turn = &params["turn"];
                let ok = turn["status"] == "completed";
                vec![
                    Out::Usage {
                        cost_usd: None,
                        turns: Some(self.turns),
                        tokens: None,
                    },
                    Out::Done {
                        ok,
                        result: self.last_message.clone(),
                        error: (!ok).then(|| {
                            turn["error"]["message"].as_str().map_or_else(
                                || format!("the Codex turn ended {}", turn["status"]),
                                str::to_owned,
                            )
                        }),
                    },
                ]
            }
            _ => Vec::new(),
        }
    }

    fn completed(&mut self, item: &Value) -> Vec<Out> {
        let entry = match item["type"].as_str() {
            Some("agentMessage") => {
                let text = item["text"].as_str().unwrap_or_default().to_owned();
                self.last_message = Some(text.clone());
                Out::Entry {
                    kind: "assistant",
                    text,
                }
            }
            Some("commandExecution") => Out::Entry {
                kind: "tool",
                text: format!("$ {} (exit {})", brief(&item["command"]), item["exitCode"]),
            },
            Some("fileChange") => Out::Entry {
                kind: "tool",
                text: format!(
                    "edit {}",
                    self.edits
                        .get(item["id"].as_str().unwrap_or_default())
                        .map(|p| p.join(", "))
                        .unwrap_or_default()
                ),
            },
            Some("mcpToolCall") => Out::Entry {
                kind: "tool",
                text: format!(
                    "{} {}",
                    item["tool"].as_str().unwrap_or("?"),
                    brief(&item["arguments"])
                ),
            },
            _ => return Vec::new(),
        };
        vec![entry]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> Start {
        Start {
            cwd: "/w".into(),
            exe: "/bin/dc".into(),
            mode: Mode::Manual,
            prompt: "do it".into(),
            resume: None,
            model: None,
            review: false,
        }
    }

    fn sent(out: &[Out]) -> Vec<Value> {
        out.iter()
            .filter_map(|o| match o {
                Out::Send(line) => serde_json::from_str(line).ok(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_turn_runs_from_initialize_to_completed() {
        let mut c = Codex::new(start());
        assert_eq!(sent(&c.begin())[0]["method"], "initialize");
        let next = sent(&c.on_line(r#"{"id":1,"result":{}}"#));
        assert_eq!(next[0]["method"], "initialized");
        assert_eq!(next[1]["method"], "thread/start");
        assert_eq!(next[1]["params"]["approvalPolicy"], "untrusted");
        let out = c.on_line(r#"{"id":2,"result":{"thread":{"id":"th-1"}}}"#);
        assert!(out.contains(&Out::Session("th-1".into())));
        assert_eq!(sent(&out)[0]["params"]["input"][0]["text"], "do it");
        c.on_line(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"all done"}}}"#);
        let done = c.on_line(r#"{"method":"turn/completed","params":{"threadId":"th-1","turn":{"id":"u","status":"completed"}}}"#);
        assert!(
            matches!(done.last(), Some(Out::Done { ok: true, result: Some(r), .. }) if r == "all done")
        );
    }

    #[test]
    fn a_file_change_approval_names_the_paths_from_its_item() {
        let mut c = Codex::new(start());
        c.on_line(r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"i1","changes":[{"path":"/w/a.txt"}]}}}"#);
        let ask = c.on_line(r#"{"id":9,"method":"item/fileChange/requestApproval","params":{"itemId":"i1","threadId":"t","turnId":"u","startedAtMs":1}}"#);
        assert!(
            matches!(&ask[0], Out::Ask { tool, input, .. } if tool == "codex.fileChange" && input["paths"][0] == "/w/a.txt")
        );
        assert_eq!(
            Codex::answer(&json!(9), true),
            r#"{"id":9,"result":{"decision":"accept"}}"#
        );
        let refused =
            sent(&c.on_line(r#"{"id":10,"method":"item/tool/requestUserInput","params":{}}"#));
        assert_eq!(refused[0]["error"]["code"], -32601);
    }

    #[test]
    fn the_context_is_the_last_calls_input_not_the_threads_total() {
        let mut c = Codex::new(start());
        let out = c.on_line(
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"total":{"totalTokens":400000,"inputTokens":390000,"cachedInputTokens":300000,"outputTokens":10000,"reasoningOutputTokens":0},"last":{"totalTokens":9100,"inputTokens":9000,"cachedInputTokens":8000,"outputTokens":100,"reasoningOutputTokens":0}}}}"#,
        );
        assert_eq!(
            out,
            vec![Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: Some(9000)
            }]
        );
    }
}
