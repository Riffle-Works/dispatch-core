//! The fake as `codex app-server`: JSON-RPC over stdio.

use super::{Value, commit, emit, json, perform, plan, tool_of};
use std::io::BufRead;

fn read(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> Option<Value> {
    loop {
        let line = lines.next()?.ok()?;
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            return Some(v);
        }
    }
}

/// Ask the client to approve; whether it accepted.
fn ask(
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    id: u64,
    method: &str,
    params: &Value,
) -> bool {
    emit(&json!({ "id": id, "method": method, "params": params }));
    while let Some(msg) = read(lines) {
        if msg["id"] == id && msg.get("method").is_none() {
            return msg["result"]["decision"] == "accept";
        }
    }
    false
}

/// The thread's context was compacted in `turn`.
fn compacted(turn: &str) {
    emit(
        &json!({ "method": "item/completed", "params": { "turnId": turn,
        "item": { "type": "contextCompaction", "id": "c1" } } }),
    );
}

pub fn run(script: &Value) {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut thread = format!("th-{}", std::process::id());
    let mut asks = 1000;
    while let Some(msg) = read(&mut lines) {
        let id = msg["id"].clone();
        match msg["method"].as_str() {
            Some("initialize") => emit(&json!({ "id": id, "result": { "userAgent": "fake" } })),
            Some("thread/start" | "thread/resume") => {
                super::record(script, &msg["params"]["config"]);
                if let Some(t) = msg["params"]["threadId"].as_str() {
                    t.clone_into(&mut thread);
                }
                emit(&json!({ "id": id, "result": { "thread": { "id": thread } } }));
            }
            Some("thread/compact/start") => {
                emit(&json!({ "id": id, "result": {} }));
                compacted("turn-0");
                emit(
                    &json!({ "method": "turn/completed", "params": { "threadId": thread,
                    "turn": { "id": "turn-0", "status": "completed" } } }),
                );
            }
            Some("thread/inject_items") => {
                emit(&json!({ "id": id, "result": {} }));
                let text = msg["params"]["items"][0]["content"][0]["text"].as_str();
                super::heard(script, "inject", text.unwrap_or_default());
            }
            Some("turn/start") => {
                emit(&json!({ "id": id, "result": { "turn": { "id": "turn-1" } } }));
                let prompt = msg["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let (steps, review) = plan(script, &prompt);
                super::heard(script, "turn", &prompt);
                for (n, step) in steps.iter().enumerate() {
                    if step.get("compact").is_some() {
                        compacted("turn-1");
                        if let Some(steer) = read(&mut lines) {
                            let text = steer["params"]["input"][0]["text"].as_str();
                            super::heard(script, "steer", text.unwrap_or_default());
                        }
                    }
                    if let Some(text) = step["say"].as_str() {
                        emit(&json!({ "method": "item/completed", "params": { "item": {
                            "type": "agentMessage", "id": format!("m{n}"), "text": text } } }));
                    }
                    if step.get("write").is_some() || step.get("tool").is_some() {
                        let (tool, input) = tool_of(step);
                        let item = format!("i{n}");
                        let allowed = if tool == "Write" {
                            emit(&json!({ "method": "item/started", "params": { "item": {
                                "type": "fileChange", "id": item, "changes": [{ "path": input["file_path"] }] } } }));
                            asks += 1;
                            step["ask"] != true
                                || ask(
                                    &mut lines,
                                    asks,
                                    "item/fileChange/requestApproval",
                                    &json!({ "itemId": item, "threadId": thread, "turnId": "turn-1", "startedAtMs": 0 }),
                                )
                        } else {
                            asks += 1;
                            step["ask"] != true
                                || ask(
                                    &mut lines,
                                    asks,
                                    "item/commandExecution/requestApproval",
                                    &json!({ "itemId": item, "threadId": thread, "turnId": "turn-1",
                                        "command": input["command"], "startedAtMs": 0 }),
                                )
                        };
                        if allowed {
                            perform(step);
                        }
                    }
                    if let Some(m) = step["commit"].as_str() {
                        commit(m);
                    }
                }
                let mut calls = super::calls(script);
                if calls.is_empty() {
                    calls.push(1000);
                }
                // `total` grows over the thread; `last` is each call alone.
                let mut total = 0;
                for tokens in calls {
                    total += tokens + 50;
                    let last = json!({ "inputTokens": tokens, "cachedInputTokens": tokens / 2,
                        "outputTokens": 50, "reasoningOutputTokens": 0, "totalTokens": tokens + 50 });
                    emit(&json!({ "method": "thread/tokenUsage/updated", "params": {
                        "threadId": thread, "turnId": "turn-1", "tokenUsage": {
                        "total": { "totalTokens": total }, "last": last,
                        "modelContextWindow": script["window"] } } }));
                }
                let failed = review.is_none() && script["fail"].is_string();
                let turn = if failed {
                    json!({ "id": "turn-1", "status": "failed", "error": { "message": script["fail"] } })
                } else {
                    json!({ "id": "turn-1", "status": "completed" })
                };
                emit(
                    &json!({ "method": "turn/completed", "params": { "threadId": thread, "turn": turn } }),
                );
            }
            _ => {}
        }
    }
}
