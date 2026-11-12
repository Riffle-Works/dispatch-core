//! The fake as Claude Code: stream-json, the hook and the prompt tool.

use super::{Mcp, Value, commit, emit, json, perform, plan, sh, tool_of};
use std::io::BufRead;

/// Run the `PreToolUse` hook: `Some(allow)` when it decided.
fn hook(settings: &Value, tool: &str, input: &Value) -> Option<(bool, String)> {
    let command = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"].as_str()?;
    let payload = json!({ "hook_event_name": "PreToolUse", "tool_name": tool,
        "tool_input": input, "tool_use_id": "toolu_fake" });
    let file = std::env::temp_dir().join(format!("fake-hook-{}.json", std::process::id()));
    std::fs::write(&file, payload.to_string()).ok()?;
    let (ok, out) = sh(&format!("{command} < '{}'", file.display()));
    let _ = std::fs::remove_file(&file);
    if !ok {
        return Some((false, "the hook blocked it".into()));
    }
    let answer: Value = serde_json::from_str(out.trim()).ok()?;
    let decision = &answer["hookSpecificOutput"];
    let reason = decision["permissionDecisionReason"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    match decision["permissionDecision"].as_str()? {
        "allow" => Some((true, reason)),
        "deny" => Some((false, reason)),
        _ => None,
    }
}

fn say(text: &str) {
    emit(
        &json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }),
    );
}

/// Call a tool on Dispatch's MCP server, as Claude Code would: the hook
/// first, then the call, then what it answered as the next thing said.
fn call_tool(
    settings: &Value,
    config: &Value,
    mcp: &mut Option<Mcp>,
    tool: &str,
    arguments: &Value,
) {
    let name = format!("mcp__dispatch__{tool}");
    emit(&json!({ "type": "assistant", "message": { "content": [
        { "type": "tool_use", "id": "toolu_fake", "name": name, "input": arguments }] } }));
    if let Some((false, why)) = hook(settings, &name, arguments) {
        say(&format!("{tool} was refused: {why}"));
        return;
    }
    if mcp.is_none() {
        *mcp = Mcp::start(config);
    }
    let answer = mcp.as_mut().and_then(|m| {
        m.call(
            "tools/call",
            &json!({ "name": tool, "arguments": arguments }),
        )
    });
    let text = answer
        .as_ref()
        .and_then(|a| a["content"][0]["text"].as_str())
        .unwrap_or("no answer")
        .to_owned();
    say(&format!("{tool} said: {text}"));
}

pub fn run(args: &[String], script: &Value) {
    let mut first = String::new();
    let _ = std::io::stdin().lock().read_line(&mut first);
    let opening: Value = serde_json::from_str(&first).unwrap_or_default();
    let prompt = opening["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let settings: Value = super::arg_after(args, "--settings")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mcp_config: Value = super::arg_after(args, "--mcp-config")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let session = super::arg_after(args, "--resume")
        .unwrap_or_else(|| format!("fake-session-{}", std::process::id()));
    emit(&json!({ "type": "system", "subtype": "init", "session_id": session, "model": "fake" }));
    if script["echoPrompt"] == true {
        say(&format!("prompt: {prompt}"));
    }
    let (steps, review) = plan(script, &prompt);
    let mut mcp: Option<Mcp> = None;
    for step in &steps {
        if let Some(tool) = step["mcp"].as_str() {
            call_tool(&settings, &mcp_config, &mut mcp, tool, &step["arguments"]);
        }
        if let Some(ms) = step["sleepMs"].as_u64() {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if let Some(text) = step["say"].as_str() {
            say(text);
        }
        if step.get("write").is_some() || step.get("tool").is_some() {
            let (tool, input) = tool_of(step);
            emit(&json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "id": "toolu_fake", "name": tool, "input": input }] } }));
            let mut verdict = hook(&settings, &tool, &input);
            if verdict.is_none() && step["ask"] == true {
                if mcp.is_none() {
                    mcp = Mcp::start(&mcp_config);
                }
                let answer = mcp.as_mut().and_then(|m| {
                    m.call(
                        "tools/call",
                        &json!({ "name": "approve", "arguments": {
                        "tool_name": tool, "input": input, "tool_use_id": "toolu_fake" } }),
                    )
                });
                let text = answer
                    .as_ref()
                    .and_then(|a| a["content"][0]["text"].as_str())
                    .and_then(|t| serde_json::from_str::<Value>(t).ok())
                    .unwrap_or_default();
                verdict = Some((
                    text["behavior"] == "allow",
                    text["message"].as_str().unwrap_or("").to_owned(),
                ));
            }
            let (allowed, why) = verdict.unwrap_or((true, String::new()));
            if allowed {
                perform(step);
            } else {
                emit(&json!({ "type": "user", "message": { "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_fake", "is_error": true, "content": why }] } }));
            }
        }
        if let Some(m) = step["commit"].as_str() {
            commit(m);
        }
    }
    let cost = script["cost"].as_f64().unwrap_or(0.01);
    let budget = super::arg_after(args, "--max-budget-usd").and_then(|b| b.parse::<f64>().ok());
    let (subtype, error) = match (script["fail"].as_str(), budget) {
        (Some(why), _) if review.is_none() => ("error_during_execution", Some(why.to_owned())),
        (_, Some(max)) if cost >= max => ("error_max_budget_usd", None),
        _ => ("success", None),
    };
    let mut result = json!({ "type": "result", "subtype": subtype, "is_error": subtype != "success",
        "result": error.or(review).unwrap_or_else(|| "Done.".into()), "session_id": session,
        "total_cost_usd": cost, "num_turns": script["turns"].as_u64().unwrap_or(1) });
    if let Some(tokens) = script["tokens"].as_u64() {
        result["usage"] = json!({ "input_tokens": tokens });
    }
    emit(&result);
}
