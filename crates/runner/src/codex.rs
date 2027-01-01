//! Codex through `codex app-server`: JSON-RPC over stdio, one JSON object a
//! line, no `jsonrpc` field. The client starts a thread (or resumes one),
//! starts a turn with the prompt, follows item notifications, and answers
//! the server's approval requests. Method names and shapes are from the
//! schema `codex app-server generate-json-schema` writes (codex 0.163).

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::model::Mode;
use crate::protocol::{Out, brief};

/// What an MCP elicitation that is not a tool call is asked as.
pub const ELICITATION: &str = "codex.mcpElicitation";

/// An MCP elicitation as a tool call to decide. Codex asks one before each
/// MCP tool call (`_meta.codex_approval_kind` is `mcp_tool_call`); that one
/// is named as Claude Code names the tool, `mcp__<server>__<tool>`, so a
/// run's own Dispatch calls go through unasked and the rest ask, exactly as
/// they do for Claude. Any other elicitation asks a person with its words.
fn elicitation(id: &Value, params: &Value) -> Out {
    let meta = &params["_meta"];
    let server = params["serverName"].as_str().unwrap_or_default();
    let tool = meta["tool_name"].as_str().unwrap_or_default();
    if meta["codex_approval_kind"] == "mcp_tool_call" && !server.is_empty() && !tool.is_empty() {
        let input = match &meta["tool_params"] {
            Value::Object(_) => meta["tool_params"].clone(),
            _ => json!({}),
        };
        return Out::Ask {
            id: id.clone(),
            tool: format!("mcp__{server}__{tool}"),
            input,
        };
    }
    Out::Ask {
        id: id.clone(),
        tool: ELICITATION.into(),
        input: json!({ "serverName": server, "message": params["message"], "url": params["url"] }),
    }
}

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
    /// Images to show with the prompt, by path (the Overseer's
    /// attachments).
    pub images: Vec<String>,
    pub resume: Option<String>,
    pub model: Option<String>,
    /// How hard it thinks; unset, Claude's [`super::claude::EFFORT`].
    pub effort: Option<String>,
    /// A review phase: read-only, and nothing asked.
    pub review: bool,
    /// Compact the resumed thread before its turn, so that what Dispatch
    /// tells it then is heard by the turn.
    pub compact_first: bool,
    /// What a compaction's summary must keep.
    pub compact_prompt: Option<String>,
    /// The environment the Dispatch MCP server needs, by name: Codex starts
    /// MCP servers with a scrubbed environment and passes on only what it
    /// is told. Only names that are set: Codex refuses an unset one.
    pub forward: Vec<String>,
    /// The person's MCP servers this phase gets, as `mcp_servers` tables:
    /// each one Codex's own config defines is named, `enabled` or not.
    pub servers: serde_json::Map<String, Value>,
}

/// What the Dispatch MCP server reads from its environment: which core,
/// which session, and whether it serves the Overseer.
pub const MCP_ENV: &[&str] = &[
    "DISPATCH_CORE_HOME",
    "DISPATCH_SESSION",
    "DISPATCH_SESSION_TOKEN",
    "DISPATCH_OVERSEER",
    "DISPATCH_STALL_AFTER_MS",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Req {
    Initialize,
    Thread,
    Compact,
    Turn,
}

/// The id of the request that tells a compacted thread what Dispatch keeps.
const RESTATE: &str = "restate";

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
    /// Whether the thread is being compacted ahead of its turn.
    compacting: bool,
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
            compacting: false,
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

    /// The effort in Codex's words, which stop at `xhigh`.
    fn effort(&self) -> &str {
        match self.start.effort.as_deref() {
            None => super::claude::EFFORT,
            Some("max") => "xhigh",
            Some(e) => e,
        }
    }

    fn thread_params(&self) -> Value {
        let (policy, sandbox) = match (self.start.review, self.start.mode) {
            (true, _) => ("never", "read-only"),
            (false, Mode::BypassPermissions) => ("untrusted", "danger-full-access"),
            (false, Mode::Auto) => ("on-request", "workspace-write"),
            (false, _) => ("untrusted", "workspace-write"),
        };
        let mut servers = self.start.servers.clone();
        servers.insert(
            "dispatch".into(),
            json!({
                "command": self.start.exe,
                "args": ["mcp"],
                "env_vars": self.start.forward,
            }),
        );
        let mut params = json!({
            "cwd": self.start.cwd,
            "approvalPolicy": policy,
            "sandbox": sandbox,
            "config": { "model_reasoning_effort": self.effort(), "mcp_servers": servers },
        });
        if let Some(prompt) = &self.start.compact_prompt {
            params["config"]["compact_prompt"] = Value::from(prompt.clone());
        }
        if let Some(model) = &self.start.model {
            params["model"] = Value::from(model.clone());
        }
        if let Some(id) = &self.start.resume {
            params["threadId"] = Value::from(id.clone());
        }
        params
    }

    /// The answer to an approval request, keyed by its id. `tool` is the
    /// name it was asked under: an MCP tool call or other elicitation is
    /// answered with an `action`, a command or file change with a
    /// `decision`.
    pub fn answer(id: &Value, tool: &str, allow: bool) -> String {
        if tool == ELICITATION || tool.starts_with("mcp__") {
            let result = if allow {
                json!({ "action": "accept", "content": {} })
            } else {
                json!({ "action": "decline", "content": null })
            };
            return json!({ "id": id, "result": result }).to_string();
        }
        let decision = if allow { "accept" } else { "decline" };
        json!({ "id": id, "result": { "decision": decision } }).to_string()
    }

    /// The turn itself, on the thread as it now is.
    fn begin_turn(&mut self, thread: &str) -> Out {
        let mut input = vec![json!({ "type": "text", "text": self.start.prompt })];
        input.extend(
            self.start
                .images
                .iter()
                .map(|path| json!({ "type": "localImage", "path": path })),
        );
        self.request(
            Req::Turn,
            "turn/start",
            &json!({ "threadId": thread, "input": input }),
        )
    }

    /// Tell a compacted thread `text`: in the turn that runs, or before the
    /// next one. Refused, it comes back as [`Out::Unheard`].
    pub fn restate(thread: &str, turn: Option<&str>, text: &str) -> String {
        match turn {
            Some(turn) => json!({ "id": RESTATE, "method": "turn/steer", "params": {
                "threadId": thread, "expectedTurnId": turn,
                "input": [{ "type": "text", "text": text }] } }),
            None => json!({ "id": RESTATE, "method": "thread/inject_items", "params": {
                "threadId": thread, "items": [{ "type": "message", "role": "user",
                    "content": [{ "type": "input_text", "text": text }] }] } }),
        }
        .to_string()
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
        if id == RESTATE && msg.get("error").is_some() {
            return vec![Out::Unheard];
        }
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
                self.compacting = self.start.compact_first && self.start.resume.is_some();
                let next = if self.compacting {
                    let params = json!({ "threadId": thread });
                    self.request(Req::Compact, "thread/compact/start", &params)
                } else {
                    self.begin_turn(&thread)
                };
                vec![
                    Out::Session(thread),
                    Out::Entry {
                        kind: "system",
                        text: "Codex started".into(),
                    },
                    next,
                ]
            }
            Req::Compact | Req::Turn => Vec::new(),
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
            "mcpServer/elicitation/request" => vec![elicitation(id, params)],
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
            // One ahead of the turn is told of when it is over.
            "item/completed" if params["item"]["type"] == "contextCompaction" => {
                if self.compacting {
                    return Vec::new();
                }
                vec![Out::Compacted {
                    thread: self.thread.clone(),
                    turn: params["turnId"].as_str().map(str::to_owned),
                }]
            }
            "item/completed" => self.completed(&params["item"]),
            // `total` sums every call in the thread; `last` is the latest
            // call alone, whose input (cached input included) is the
            // context's size.
            "thread/tokenUsage/updated" => vec![Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: params["tokenUsage"]["last"]["inputTokens"].as_u64(),
                window: params["tokenUsage"]["modelContextWindow"].as_u64(),
            }],
            "turn/completed" if self.compacting && params["turn"]["status"] == "completed" => {
                self.compacting = false;
                let thread = self.thread.clone().unwrap_or_default();
                let turn = self.begin_turn(&thread);
                vec![
                    Out::Compacted {
                        thread: Some(thread),
                        turn: None,
                    },
                    turn,
                ]
            }
            "turn/completed" => {
                self.turns += 1;
                let turn = &params["turn"];
                let ok = turn["status"] == "completed";
                vec![
                    Out::Usage {
                        cost_usd: None,
                        turns: Some(self.turns),
                        tokens: None,
                        window: None,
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
            images: Vec::new(),
            resume: None,
            model: None,
            effort: None,
            review: false,
            compact_first: false,
            compact_prompt: None,
            forward: Vec::new(),
            servers: serde_json::Map::new(),
        }
    }

    #[test]
    fn a_thread_gets_dispatch_and_exactly_the_chosen_servers() {
        let mut servers = serde_json::Map::new();
        servers.insert("repl".into(), json!({ "enabled": false }));
        servers.insert("gh".into(), json!({ "command": "gh-mcp" }));
        // A person's own `dispatch` never replaces Dispatch's.
        servers.insert("dispatch".into(), json!({ "command": "theirs" }));
        let c = Codex::new(Start { servers, ..start() });
        let got = &c.thread_params()["config"]["mcp_servers"];
        assert_eq!(got["repl"], json!({ "enabled": false }));
        assert_eq!(got["gh"]["command"], "gh-mcp");
        assert_eq!(got["dispatch"]["command"], "/bin/dc");
        assert_eq!(got["dispatch"]["args"], json!(["mcp"]));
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
    fn auto_lets_codex_decide_when_to_ask() {
        let c = Codex::new(Start {
            mode: Mode::Auto,
            ..start()
        });
        let params = c.thread_params();
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["sandbox"], "workspace-write");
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
    fn a_full_thread_is_compacted_and_told_before_its_turn() {
        let mut c = Codex::new(Start {
            resume: Some("th-1".into()),
            compact_first: true,
            compact_prompt: Some("keep decisions".into()),
            ..start()
        });
        c.begin();
        let resumed = sent(&c.on_line(r#"{"id":1,"result":{}}"#));
        assert_eq!(
            resumed[1]["params"]["config"]["compact_prompt"],
            "keep decisions"
        );
        let out = sent(&c.on_line(r#"{"id":2,"result":{"thread":{"id":"th-1"}}}"#));
        assert_eq!(out.len(), 1, "the turn waits: {out:?}");
        assert_eq!(out[0]["method"], "thread/compact/start");
        let item = r#"{"method":"item/completed","params":{"turnId":"u0","item":{"type":"contextCompaction"}}}"#;
        assert_eq!(c.on_line(item), vec![], "told once it is over");
        let out = c.on_line(
            r#"{"method":"turn/completed","params":{"turn":{"id":"u0","status":"completed"}}}"#,
        );
        let told = Out::Compacted {
            thread: Some("th-1".into()),
            turn: None,
        };
        assert_eq!(out[0], told, "before the turn: {out:?}");
        assert_eq!(sent(&out)[0]["method"], "turn/start");
        // One Codex does by itself is told of inside the turn.
        let out = c.on_line(&item.replace("u0", "u1"));
        let told = Out::Compacted {
            thread: Some("th-1".into()),
            turn: Some("u1".into()),
        };
        assert_eq!(out, vec![told]);
    }

    #[test]
    fn a_compaction_that_fails_ends_the_turn_and_a_refused_restatement_is_known() {
        let mut c = Codex::new(Start {
            resume: Some("th-1".into()),
            compact_first: true,
            ..start()
        });
        c.begin();
        c.on_line(r#"{"id":1,"result":{}}"#);
        c.on_line(r#"{"id":2,"result":{"thread":{"id":"th-1"}}}"#);
        let out = c.on_line(r#"{"method":"turn/completed","params":{"turn":{"status":"failed","error":{"message":"Error running remote compact task: no"}}}}"#);
        assert!(
            matches!(out.last(), Some(Out::Done { ok: false, error: Some(e), .. }) if e.contains("compact")),
            "{out:?}"
        );
        let said: Value = serde_json::from_str(&Codex::restate("t", None, "S")).unwrap();
        assert_eq!(said["method"], "thread/inject_items");
        assert_eq!(said["params"]["items"][0]["content"][0]["text"], "S");
        let said: Value = serde_json::from_str(&Codex::restate("t", Some("u"), "S")).unwrap();
        assert_eq!(said["method"], "turn/steer");
        assert_eq!(said["params"]["expectedTurnId"], "u");
        let refused = r#"{"id":"restate","error":{"message":"no active turn"}}"#;
        assert_eq!(c.on_line(refused), vec![Out::Unheard]);
        assert_eq!(c.on_line(r#"{"id":"restate","result":{}}"#), vec![]);
    }

    #[test]
    fn images_go_with_the_prompt_as_local_images() {
        let mut c = Codex::new(Start {
            images: vec!["/o/shot.png".into()],
            ..start()
        });
        c.begin();
        c.on_line(r#"{"id":1,"result":{}}"#);
        let out = c.on_line(r#"{"id":2,"result":{"thread":{"id":"th-1"}}}"#);
        let input = &sent(&out)[0]["params"]["input"];
        assert_eq!(input[0]["text"], "do it");
        assert_eq!(
            input[1],
            json!({ "type": "localImage", "path": "/o/shot.png" })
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
            Codex::answer(&json!(9), "codex.fileChange", true),
            r#"{"id":9,"result":{"decision":"accept"}}"#
        );
        let refused =
            sent(&c.on_line(r#"{"id":10,"method":"item/tool/requestUserInput","params":{}}"#));
        assert_eq!(refused[0]["error"]["code"], -32601);
    }

    #[test]
    fn the_dispatch_server_is_handed_the_runs_core_and_session_by_name() {
        // Codex starts MCP servers with a scrubbed environment: without
        // these the server found no token and started a core in the
        // default home, as a new session, instead of reaching the run's.
        let mut s = start();
        s.forward = vec!["DISPATCH_CORE_HOME".into(), "DISPATCH_SESSION_TOKEN".into()];
        let mut c = Codex::new(s);
        c.begin();
        let thread = sent(&c.on_line(r#"{"id":1,"result":{}}"#))[1].clone();
        let server = &thread["params"]["config"]["mcp_servers"]["dispatch"];
        assert_eq!(
            server["env_vars"],
            json!(["DISPATCH_CORE_HOME", "DISPATCH_SESSION_TOKEN"])
        );
        assert!(
            server.get("env").is_none(),
            "names only: no token in the config"
        );
    }

    #[test]
    fn an_mcp_tool_approval_is_asked_by_the_name_claude_code_gives_it() {
        // Codex asks before each MCP tool call with an elicitation; refusing
        // it reads to the agent as a person rejecting every Dispatch call.
        let mut c = Codex::new(start());
        let ask = c.on_line(
            r#"{"id":11,"method":"mcpServer/elicitation/request","params":{"serverName":"dispatch","threadId":"t","turnId":"u","mode":"form","message":"Allow the dispatch MCP server to run tool \"task_comment\"?","requestedSchema":{"type":"object","properties":{}},"_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"task_comment","tool_params":{"text":"hi"}}}}"#,
        );
        assert!(
            matches!(&ask[0], Out::Ask { id, tool, input } if *id == json!(11) && tool == "mcp__dispatch__task_comment" && input["text"] == "hi"),
            "{ask:?}"
        );
        assert_eq!(
            Codex::answer(&json!(11), "mcp__dispatch__task_comment", true),
            r#"{"id":11,"result":{"action":"accept","content":{}}}"#
        );
        assert_eq!(
            Codex::answer(&json!(11), "mcp__dispatch__task_comment", false),
            r#"{"id":11,"result":{"action":"decline","content":null}}"#
        );

        // Any other elicitation asks a person with what it says, and is
        // answered the same way.
        let other = c.on_line(
            r#"{"id":12,"method":"mcpServer/elicitation/request","params":{"serverName":"docs","threadId":"t","mode":"url","message":"Sign in","url":"https://x","elicitationId":"e"}}"#,
        );
        assert!(
            matches!(&other[0], Out::Ask { tool, input, .. } if tool == ELICITATION && input["message"] == "Sign in" && input["serverName"] == "docs"),
            "{other:?}"
        );
        assert!(Codex::answer(&json!(12), ELICITATION, true).contains(r#""action":"accept""#));
    }

    #[test]
    fn the_context_is_the_last_calls_input_not_the_threads_total() {
        let mut c = Codex::new(start());
        let out = c.on_line(
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"total":{"totalTokens":400000,"inputTokens":390000,"cachedInputTokens":300000,"outputTokens":10000,"reasoningOutputTokens":0},"last":{"totalTokens":9100,"inputTokens":9000,"cachedInputTokens":8000,"outputTokens":100,"reasoningOutputTokens":0},"modelContextWindow":272000}}}"#,
        );
        assert_eq!(
            out,
            vec![Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: Some(9000),
                window: Some(272_000)
            }]
        );
    }
}
