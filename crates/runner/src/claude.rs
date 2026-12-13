//! Claude Code in its protocol mode: `claude -p` with stream-json in and
//! out, approvals through Dispatch's MCP as the permission prompt tool, and
//! a `PreToolUse` hook that holds writes outside the run's worktree and
//! anything the floor covers. See `docs/decisions/agent-protocols.md`.

use serde_json::{Value, json};

use crate::model::Mode;
use crate::protocol::{Out, brief};

/// The MCP tool Claude Code asks for permission: `approve` on the server the
/// run's `--mcp-config` names `dispatch`.
pub const PROMPT_TOOL: &str = "mcp__dispatch__approve";
/// How long the hook may wait for a person, in seconds: a week.
const HOOK_TIMEOUT_S: u64 = 7 * 24 * 60 * 60;
/// How hard every agent thinks, whatever the person's own setting.
pub const EFFORT: &str = "medium";

/// How one Claude phase starts.
#[derive(Debug, Clone)]
pub struct Start<'a> {
    pub program: &'a str,
    /// This program, `dispatch-core`, for the MCP server and the hook.
    pub exe: &'a str,
    pub mode: Mode,
    pub resume: Option<&'a str>,
    pub model: Option<&'a str>,
    /// A review phase: read-only, nothing that would prompt is allowed.
    pub review: bool,
    /// The Overseer: it works only through Dispatch, so it gets Dispatch's
    /// server alone (the person's own fill the context) and every tool up
    /// front (a deferred one is never loaded by a smaller model).
    pub overseer: bool,
    /// Session-only plugin folders (`--plugin-dir`): the Overseer's carry
    /// each project's repo skills, since it works outside every repo.
    pub plugins: &'a [String],
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The argv that starts Claude Code for one phase.
pub fn argv(s: &Start<'_>) -> Vec<String> {
    let mcp = json!({ "mcpServers": { "dispatch": { "command": s.exe, "args": ["mcp"] } } });
    let mut settings = json!({
        "hooks": { "PreToolUse": [{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": format!("{} run-hook", quote(s.exe)),
                "timeout": HOOK_TIMEOUT_S,
            }],
        }] },
        // Bare mode drops every hook; a repo's settings must not turn it on.
        // No background jobs: an agent that backgrounds one and ends its
        // turn to wait ends its session. A long command runs in the
        // foreground instead, for up to an hour.
        "env": {
            "CLAUDE_CODE_SIMPLE": "0",
            "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS": "1",
            "BASH_DEFAULT_TIMEOUT_MS": "1800000",
            "BASH_MAX_TIMEOUT_MS": "3600000",
        },
        "disableSkillShellExecution": true,
    });
    let mut argv: Vec<String> = [
        s.program,
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        PROMPT_TOOL,
        "--permission-mode",
        if s.review {
            "dontAsk"
        } else {
            s.mode.claude_word()
        },
    ]
    .iter()
    .map(|w| (*w).to_owned())
    .collect();
    if s.overseer {
        settings["env"]["ENABLE_TOOL_SEARCH"] = Value::from("false");
        argv.push("--strict-mcp-config".into());
        // Its person watches the reply as it is written.
        argv.push("--include-partial-messages".into());
        // Only Dispatch's setup: the person's own plugins, hooks and
        // skills cost every turn context and time and serve none of it.
        argv.extend(["--setting-sources".into(), "project,local".into()]);
    }
    // Medium thinking answers sooner; most steps need no more.
    argv.extend(["--effort".into(), EFFORT.into()]);
    argv.extend(["--mcp-config".into(), mcp.to_string()]);
    argv.extend(["--settings".into(), settings.to_string()]);
    for dir in s.plugins {
        argv.extend(["--plugin-dir".into(), dir.clone()]);
    }
    if let Some(id) = s.resume {
        argv.extend(["--resume".into(), id.to_owned()]);
    }
    if let Some(model) = s.model {
        argv.extend(["--model".into(), model.to_owned()]);
    }
    argv
}

/// The prompt as the one user message on stdin.
pub fn opening(prompt: &str) -> String {
    opening_with(prompt, &[])
}

/// An image to show with a prompt: its media type and its bytes in base64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    pub base64: String,
}

/// The prompt as one user message, with `images` as image blocks before
/// its words. Without images the content is the prompt itself.
pub fn opening_with(prompt: &str, images: &[Image]) -> String {
    let content = if images.is_empty() {
        Value::from(prompt)
    } else {
        let mut blocks: Vec<Value> = images
            .iter()
            .map(|i| {
                json!({ "type": "image", "source": {
                    "type": "base64", "media_type": i.mime, "data": i.base64 } })
            })
            .collect();
        blocks.push(json!({ "type": "text", "text": prompt }));
        Value::Array(blocks)
    };
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    })
    .to_string()
}

/// What one line of Claude Code's stdout means.
pub fn parse(line: &str) -> Vec<Out> {
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        let text = line.trim();
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![Out::Entry {
                kind: "system",
                text: text.to_owned(),
            }]
        };
    };
    match msg["type"].as_str() {
        Some("system") if msg["subtype"] == "init" => {
            let mut out = Vec::new();
            if let Some(id) = msg["session_id"].as_str() {
                out.push(Out::Session(id.to_owned()));
            }
            out.push(Out::Entry {
                kind: "system",
                text: format!(
                    "Claude Code started ({})",
                    msg["model"].as_str().unwrap_or("default model")
                ),
            });
            out
        }
        Some("assistant") => assistant(&msg),
        Some("user") => content(&msg, |block| {
            (block["type"] == "tool_result" && block["is_error"] == true).then(|| Out::Entry {
                kind: "error",
                text: crate::store::text_of(&block["content"]),
            })
        }),
        Some("result") => result(&msg),
        Some("stream_event") => typing(&msg),
        _ => Vec::new(),
    }
}

/// A partial message: the reply's text as it is written, from the main
/// conversation only. A new message starts the reply over.
fn typing(msg: &Value) -> Vec<Out> {
    if !msg["parent_tool_use_id"].is_null() {
        return Vec::new();
    }
    let event = &msg["event"];
    match event["type"].as_str() {
        Some("message_start") => vec![Out::Typing(None)],
        Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
            event["delta"]["text"]
                .as_str()
                .map(|t| vec![Out::Typing(Some(t.to_owned()))])
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn content(msg: &Value, each: impl Fn(&Value) -> Option<Out>) -> Vec<Out> {
    msg["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(each)
        .collect()
}

/// How large the context was at one model call, from that call's own
/// `usage`: its input of every kind (fresh, written to the cache, read from
/// it), not its output. A `result`'s usage is summed over every call in the
/// turn, so it is never read for this.
fn context_tokens(usage: &Value) -> Option<u64> {
    let usage = usage.as_object()?;
    Some(
        [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .filter_map(|k| usage.get(*k).and_then(Value::as_u64))
        .sum(),
    )
}

/// An assistant message: its text and tool calls as entries, and, from the
/// main conversation's own calls (not a subagent's), the context size.
fn assistant(msg: &Value) -> Vec<Out> {
    let mut out = content(msg, |block| match block["type"].as_str() {
        Some("text") => block["text"].as_str().map(|t| Out::Entry {
            kind: "assistant",
            text: t.to_owned(),
        }),
        Some("tool_use") => Some(Out::Entry {
            kind: "tool",
            text: format!(
                "{} {}",
                block["name"].as_str().unwrap_or("?"),
                brief(&block["input"])
            ),
        }),
        _ => None,
    });
    if msg["parent_tool_use_id"].is_null()
        && let Some(tokens) = context_tokens(&msg["message"]["usage"])
    {
        out.push(Out::Usage {
            cost_usd: None,
            turns: None,
            tokens: Some(tokens),
        });
    }
    out
}

fn result(msg: &Value) -> Vec<Out> {
    let subtype = msg["subtype"].as_str().unwrap_or("");
    let ok = subtype == "success" && msg["is_error"] != true;
    let text = msg["result"].as_str().map(str::to_owned);
    let error = (!ok).then(|| match subtype {
        "error_max_turns" => "it reached its turn cap".to_owned(),
        "error_max_budget_usd" => "it reached its spend cap".to_owned(),
        _ => text
            .clone()
            .unwrap_or_else(|| format!("Claude Code ended with `{subtype}`")),
    });
    let mut out = Vec::new();
    if let Some(id) = msg["session_id"].as_str() {
        out.push(Out::Session(id.to_owned()));
    }
    out.push(Out::Usage {
        cost_usd: msg["total_cost_usd"].as_f64(),
        turns: msg["num_turns"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok()),
        // The context size came with each call's own message.
        tokens: None,
    });
    out.push(Out::Done {
        ok,
        result: text,
        error,
    });
    out
}

/// What the permission prompt tool answers, for a decision.
pub fn prompt_answer(allow: bool, reason: &str) -> Value {
    if allow {
        json!({ "behavior": "allow" })
    } else {
        json!({ "behavior": "deny", "message": reason })
    }
}

/// What the `PreToolUse` hook prints: a decision, or nothing to let Claude
/// Code's own permission flow go on; and `context`, what the agent should
/// hear now (its person's words, mid-turn), either way.
pub fn hook_answer(decision: Option<(bool, &str)>, context: Option<&str>) -> Option<Value> {
    let mut out = json!({ "hookEventName": "PreToolUse" });
    if let Some((allow, reason)) = decision {
        out["permissionDecision"] = json!(if allow { "allow" } else { "deny" });
        out["permissionDecisionReason"] = json!(reason);
    }
    if let Some(context) = context {
        out["additionalContext"] = json!(context);
    }
    (decision.is_some() || context.is_some()).then(|| json!({ "hookSpecificOutput": out }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_messages_stream_the_main_reply_only() {
        let start = parse(
            r#"{"type":"stream_event","event":{"type":"message_start"},"parent_tool_use_id":null}"#,
        );
        assert_eq!(start, vec![Out::Typing(None)]);
        let delta = parse(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}},"parent_tool_use_id":null}"#,
        );
        assert_eq!(delta, vec![Out::Typing(Some("Hel".into()))]);
        let input = parse(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}},"parent_tool_use_id":null}"#,
        );
        assert_eq!(input, Vec::new());
        let sub = parse(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}},"parent_tool_use_id":"t-1"}"#,
        );
        assert!(sub.is_empty(), "a subagent's words are not the reply");
    }

    #[test]
    fn images_go_before_the_words_as_image_blocks() {
        let plain: Value = serde_json::from_str(&opening("hi")).unwrap();
        assert_eq!(plain["message"]["content"], "hi");
        let shot = Image {
            mime: "image/png".into(),
            base64: "UE5H".into(),
        };
        let with: Value = serde_json::from_str(&opening_with("look", &[shot])).unwrap();
        assert_eq!(
            with["message"]["content"],
            json!([
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "UE5H" } },
                { "type": "text", "text": "look" },
            ])
        );
    }

    #[test]
    fn a_result_reports_cost_turns_and_the_session() {
        let line = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s-1","total_cost_usd":0.25,"num_turns":4}"#;
        let out = parse(line);
        assert!(out.contains(&Out::Session("s-1".into())));
        assert!(out.contains(&Out::Usage {
            cost_usd: Some(0.25),
            turns: Some(4),
            tokens: None
        }));
        assert!(matches!(out.last(), Some(Out::Done { ok: true, .. })));
        let summed = parse(
            r#"{"type":"result","subtype":"success","usage":{"input_tokens":10,"cache_read_input_tokens":300000,"output_tokens":5}}"#,
        );
        assert!(
            summed.contains(&Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: None
            }),
            "a turn's summed usage is not its context: {summed:?}"
        );
        let capped = parse(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#);
        assert!(
            matches!(capped.last(), Some(Out::Done { ok: false, error: Some(e), .. }) if e.contains("turn cap"))
        );
    }

    #[test]
    fn assistant_text_and_tool_calls_become_entries() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#;
        assert_eq!(
            parse(line),
            vec![
                Out::Entry {
                    kind: "assistant",
                    text: "hi".into()
                },
                Out::Entry {
                    kind: "tool",
                    text: "Bash ls".into()
                },
            ]
        );
    }

    #[test]
    fn the_context_is_the_last_main_call_input_not_its_output_or_a_subagents() {
        let call = |parent: &str, usage: &str| {
            parse(&format!(
                r#"{{"type":"assistant","parent_tool_use_id":{parent},"message":{{"content":[],"usage":{usage}}}}}"#
            ))
        };
        let usage = r#"{"input_tokens":3,"cache_creation_input_tokens":20,"cache_read_input_tokens":100,"output_tokens":7}"#;
        assert_eq!(
            call("null", usage),
            vec![Out::Usage {
                cost_usd: None,
                turns: None,
                tokens: Some(123)
            }]
        );
        assert_eq!(call(r#""toolu_1""#, usage), Vec::new(), "a subagent's own");
        assert_eq!(call("null", "null"), Vec::new(), "no usage, no size");
    }

    #[test]
    fn the_argv_wires_the_prompt_tool_and_hook_and_no_limits() {
        let a = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Manual,
            resume: Some("s-1"),
            model: None,
            review: false,
            overseer: false,
            plugins: &[],
        });
        let has = |w: &str| a.iter().any(|x| x == w);
        assert!(has(PROMPT_TOOL) && has("--resume") && has("s-1"));
        assert!(
            !has("--max-turns") && !has("--max-budget-usd"),
            "caps only warn: Claude is never told to stop at one"
        );
        let settings = &a[a.iter().position(|x| x == "--settings").unwrap() + 1];
        assert!(settings.contains("'/bin/dc' run-hook"), "{settings}");
        assert!(
            !has("--strict-mcp-config"),
            "a run keeps the person's servers"
        );
        assert!(
            !has("--include-partial-messages"),
            "a run's log is whole lines"
        );
        assert!(
            !has("--setting-sources"),
            "a run keeps the person's plugins and skills"
        );
        let effort = a.iter().position(|x| x == "--effort").unwrap();
        assert_eq!(a[effort + 1], EFFORT, "{a:?}");
    }

    #[test]
    fn the_overseer_has_only_dispatch_and_its_tools_from_the_start() {
        // The person's own MCP servers filled the context past its limit,
        // and deferred tools a smaller model never loads left the Overseer
        // with none of its own.
        let a = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Manual,
            resume: None,
            model: Some("claude-haiku-4-5"),
            review: false,
            overseer: true,
            plugins: &[],
        });
        assert!(a.iter().any(|x| x == "--strict-mcp-config"), "{a:?}");
        assert!(a.iter().any(|x| x == "--include-partial-messages"), "{a:?}");
        let sources = a.iter().position(|x| x == "--setting-sources").unwrap();
        assert_eq!(a[sources + 1], "project,local", "{a:?}");
        let settings: Value =
            serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1])
                .unwrap();
        assert_eq!(settings["env"]["ENABLE_TOOL_SEARCH"], "false");
        assert_eq!(settings["env"]["CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"], "1");
    }

    #[test]
    fn the_overseer_gets_each_projects_skills_as_a_plugin() {
        // It works in its own folder, so repo skills reach it only this way.
        let plugins = ["/o/skills/app".to_owned(), "/o/skills/web".to_owned()];
        let a = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Manual,
            resume: Some("s-1"),
            model: None,
            review: false,
            overseer: true,
            plugins: &plugins,
        });
        let dirs: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "--plugin-dir")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(dirs, ["/o/skills/app", "/o/skills/web"], "{a:?}");
    }
}
