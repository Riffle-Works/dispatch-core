//! A Claude Code transcript (`~/.claude/projects/<folder>/<session>.jsonl`),
//! read for the session's background work: shell commands it ran in the
//! background (`toolUseResult.backgroundTaskId`) and the subagents it started
//! (`Agent`/`Task` tool calls), with where each stands. Pure, so the tests
//! need no Claude Code.

use std::collections::HashMap;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// One background task of a session.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BgTask {
    /// Claude Code's own id (`bujt5q0pe`, an agent's id, or its tool call's id).
    pub id: String,
    /// `shell` or `agent`.
    pub kind: String,
    /// What the agent said it is (its description), else the command's first line.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The file its output goes to (shell tasks).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// `running`, `completed`, `failed` or `stopped`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// ISO times from the transcript.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

const AGENT_TOOLS: &[&str] = &["Agent", "Task"];

/// Every background task in the transcript, oldest first.
pub fn tasks(jsonl: &str) -> Vec<BgTask> {
    let mut b = Builder::default();
    for line in jsonl.lines() {
        let Ok(e) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = e["timestamp"].as_str().map(str::to_owned);
        for block in e["message"]["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("tool_use") => b.on_use(block, at.as_ref()),
                Some("tool_result") => b.on_result(block, &e["toolUseResult"], at.as_ref()),
                _ => {}
            }
        }
        // Task notices reach the transcript as queued input or as a user turn
        // that is one; a notice quoted in a tool's output is not one.
        for said in notice_texts(&e) {
            b.on_notices(said, at.as_ref());
        }
    }
    b.out
}

/// The texts in an entry that Claude Code writes as task notices: a queued
/// input's content, or a user turn's text that starts with one.
fn notice_texts(e: &Value) -> Vec<&str> {
    let is_notice = |t: &&str| t.trim_start().starts_with("<task-notification>");
    if e["type"] == "queue-operation" {
        return e["content"]
            .as_str()
            .filter(is_notice)
            .into_iter()
            .collect();
    }
    if e["type"] != "user" {
        return Vec::new();
    }
    let content = &e["message"]["content"];
    if let Some(text) = content.as_str() {
        return Some(text).filter(is_notice).into_iter().collect();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .filter(is_notice)
        .collect()
}

/// The tasks found so far, and the tool calls they may answer.
#[derive(Default)]
struct Builder {
    uses: HashMap<String, Value>,
    out: Vec<BgTask>,
    by_id: HashMap<String, usize>,
}

impl Builder {
    fn running(&mut self, id: String, kind: &str, title: String, at: Option<&String>) -> usize {
        self.by_id.insert(id.clone(), self.out.len());
        self.out.push(BgTask {
            id,
            kind: kind.into(),
            title,
            command: None,
            output: None,
            state: "running".into(),
            exit_code: None,
            started_at: at.cloned(),
            ended_at: None,
        });
        self.out.len() - 1
    }

    fn end(&mut self, i: usize, state: &str, at: Option<&String>) {
        self.out[i].state = state.into();
        self.out[i].ended_at = at.cloned();
    }

    fn on_use(&mut self, b: &Value, at: Option<&String>) {
        let id = b["id"].as_str().unwrap_or_default().to_owned();
        let name = b["name"].as_str().unwrap_or_default();
        let input = &b["input"];
        if AGENT_TOOLS.contains(&name) {
            let title = text(&input["description"])
                .or_else(|| text(&input["subagent_type"]))
                .unwrap_or_else(|| "Subagent".into());
            self.running(id.clone(), "agent", title, at);
        }
        if name == "TaskStop"
            && let Some(t) = text(&input["task_id"]).or_else(|| text(&input["shell_id"]))
            && let Some(&i) = self.by_id.get(&t)
            && self.out[i].state == "running"
        {
            self.end(i, "stopped", at);
        }
        self.uses.insert(id, input.clone());
    }

    fn on_result(&mut self, b: &Value, result: &Value, at: Option<&String>) {
        let use_id = b["tool_use_id"].as_str().unwrap_or_default();
        if let Some(task) = result["backgroundTaskId"].as_str() {
            let input = self.uses.get(use_id).cloned().unwrap_or_default();
            let command = text(&input["command"]);
            let title = text(&input["description"])
                .or_else(|| {
                    command
                        .as_deref()
                        .and_then(|c| c.lines().next())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| task.to_owned());
            let i = self.running(task.to_owned(), "shell", title, at);
            self.out[i].command = command;
            self.out[i].output = text(&result["backgroundOutputPath"]);
        } else if let Some(&i) = self.by_id.get(use_id)
            && self.out[i].kind == "agent"
        {
            // A background agent answers at once with its own id and reports
            // later; a foreground one's answer is its end.
            if let Some(agent) = text(&result["agentId"]).filter(|_| launched(result)) {
                self.by_id.insert(agent.clone(), i);
                self.out[i].id = agent;
            } else {
                let failed = b["is_error"] == Value::Bool(true);
                self.end(i, if failed { "failed" } else { "completed" }, at);
            }
        }
    }

    fn on_notices(&mut self, said: &str, at: Option<&String>) {
        for n in notices(said) {
            for id in &n.ids {
                if let Some(&i) = self.by_id.get(id)
                    && self.out[i].state == "running"
                {
                    self.end(i, &n.state, at);
                    self.out[i].exit_code = n.exit_code;
                }
            }
        }
    }
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Whether an `Agent` call's answer says it went to the background.
fn launched(result: &Value) -> bool {
    matches!(
        result["status"].as_str(),
        Some("async_launched" | "launched" | "running")
    ) || result["isAsync"] == Value::Bool(true)
}

#[derive(Debug, PartialEq)]
struct Notice {
    ids: Vec<String>,
    state: String,
    exit_code: Option<i32>,
}

/// The `<task-notification>` blocks in a text.
fn notices(text: &str) -> Vec<Notice> {
    let text = text.replace("\\n", "\n").replace("\\\"", "\"");
    text.split("<task-notification>")
        .skip(1)
        .filter_map(|block| {
            let block = block.split("</task-notification>").next()?;
            let ids = tags(block, "task-id");
            let status = tags(block, "status").into_iter().next()?;
            let summary = tags(block, "summary")
                .into_iter()
                .next()
                .unwrap_or_default();
            let exit_code = summary
                .split("exit code ")
                .nth(1)
                .and_then(|r| {
                    r.trim_end_matches([')', '.'])
                        .split(|c: char| !c.is_ascii_digit() && c != '-')
                        .next()
                })
                .and_then(|n| n.parse().ok());
            let state = match status.as_str() {
                "completed" if exit_code.is_some_and(|c| c != 0) => "failed",
                "completed" => "completed",
                "failed" | "error" => "failed",
                _ => "stopped",
            };
            Some(Notice {
                ids,
                state: state.into(),
                exit_code,
            })
        })
        .collect()
}

fn tags(block: &str, name: &str) -> Vec<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    block
        .split(&open)
        .skip(1)
        .filter_map(|s| s.split(&close).next())
        .map(|s| s.trim().to_owned())
        .collect()
}
