//! The fake as Claude Code: stream-json, the hook and the prompt tool.

use super::{Mcp, Value, commit, emit, json, perform, plan, sh, tool_of};
use std::io::BufRead;

/// Run the `PreToolUse` hook: `Some(allow)` when it decided. An allowed
/// call goes on with the input the hook put in its place, if it did.
fn hook(settings: &Value, tool: &str, input: &mut Value) -> Option<(bool, String)> {
    let command = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"].as_str()?;
    let mut payload = json!({ "hook_event_name": "PreToolUse", "tool_name": tool,
        "tool_input": input, "tool_use_id": "toolu_fake",
        "cwd": std::env::current_dir().unwrap_or_default() });
    // Claude Code names the session's scratchpad to its hooks.
    if let Some(pad) = super::script()["scratchpadDir"].as_str() {
        payload["scratchpad_dir"] = json!(pad);
    }
    let file = std::env::temp_dir().join(format!("fake-hook-{}.json", std::process::id()));
    std::fs::write(&file, payload.to_string()).ok()?;
    let (ok, out) = sh(&format!("{command} < '{}'", file.display()));
    let _ = std::fs::remove_file(&file);
    if !ok {
        return Some((false, "the hook blocked it".into()));
    }
    let answer: Value = serde_json::from_str(out.trim()).ok()?;
    let decision = &answer["hookSpecificOutput"];
    if let Some(context) = decision["additionalContext"].as_str() {
        say(&format!("hook said: {context}"));
    }
    let reason = decision["permissionDecisionReason"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    match decision["permissionDecision"].as_str()? {
        "allow" => {
            if decision["updatedInput"].is_object() {
                *input = decision["updatedInput"].clone();
            }
            Some((true, reason))
        }
        "deny" => Some((false, reason)),
        _ => None,
    }
}

/// Run a command as Claude Code's shell tool does: in a shell that leads
/// its own process group, after what `CLAUDE_ENV_FILE` holds.
fn shell(settings: &Value, command: &str) {
    let env = settings["env"]["CLAUDE_ENV_FILE"].as_str();
    let env = env.and_then(|f| std::fs::read_to_string(f).ok());
    let whole = format!("{}{command}", env.unwrap_or_default());
    let mut sh = std::process::Command::new(terminals::platform::program("/bin/sh"));
    let _ = terminals::platform::detach(sh.arg("-c").arg(whole)).output();
}

fn say(text: &str) {
    emit(
        &json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }),
    );
}

/// Ask the permission prompt tool about a call: whether it was allowed,
/// and why not.
fn approve(mcp: &mut Option<Mcp>, config: &Value, tool: &str, input: &Value) -> (bool, String) {
    if mcp.is_none() {
        *mcp = Mcp::start(config);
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
    (
        text["behavior"] == "allow",
        text["message"].as_str().unwrap_or("").to_owned(),
    )
}

/// The first id in `prompt` that is `prefix` and sixteen hex digits: a
/// message (`m-`) or a task request (`rq-`).
fn id_in<'p>(prompt: &'p str, prefix: &str) -> Option<&'p str> {
    prompt.match_indices(prefix).find_map(|(at, _)| {
        let id = prompt.get(at..at + prefix.len() + 16)?;
        id[prefix.len()..]
            .chars()
            .all(|c| c.is_ascii_hexdigit())
            .then_some(id)
    })
}

/// `arguments` with each `"{message}"` (or `"{request}"`) replaced by the
/// first message (or task request) id the prompt names: how a scripted
/// agent answers what it was handed.
fn fill(arguments: &Value, prompt: &str) -> Value {
    match arguments {
        Value::String(s) if s == "{message}" => Value::from(id_in(prompt, "m-").unwrap_or(s)),
        Value::String(s) if s == "{request}" => Value::from(id_in(prompt, "rq-").unwrap_or(s)),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), fill(v, prompt)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Call a tool on Dispatch's MCP server, as Claude Code would: the hook
/// first, the permission prompt when the step asks, then the call, then
/// what it answered as the next thing said.
fn call_tool(
    settings: &Value,
    config: &Value,
    mcp: &mut Option<Mcp>,
    step: &Value,
    tool: &str,
    prompt: &str,
) {
    let arguments = &fill(&step["arguments"], prompt);
    let name = format!("mcp__dispatch__{tool}");
    emit(&json!({ "type": "assistant", "message": { "content": [
        { "type": "tool_use", "id": "toolu_fake", "name": name, "input": arguments }] } }));
    let mut verdict = hook(settings, &name, &mut arguments.clone());
    if verdict.is_none() && step["ask"] == true {
        verdict = Some(approve(mcp, config, &name, arguments));
    }
    if let Some((false, why)) = verdict {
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

/// Call a core method as this agent's session, through `dispatch-core
/// call`, and say what came of it.
fn call_core(config: &Value, method: &str, params: &Value) {
    let exe = config["mcpServers"]["dispatch"]["command"]
        .as_str()
        .unwrap_or("dispatch-core");
    let quoted = params.to_string().replace('\'', "'\\''");
    let (_, out) = sh(&format!("'{exe}' call {method} '{quoted}' 2>&1"));
    say(&format!("{method} said: {}", out.trim()));
}

/// Each config `--mcp-config` names, up to the next flag: JSON in the
/// argument, or a file holding it, as Claude Code reads them.
fn mcp_configs(args: &[String]) -> Vec<Value> {
    let Some(at) = args.iter().position(|a| a == "--mcp-config") else {
        return Vec::new();
    };
    args[at + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .map(|a| {
            serde_json::from_str(a)
                .or_else(|_| serde_json::from_str(&std::fs::read_to_string(a).unwrap_or_default()))
                .unwrap_or(Value::Null)
        })
        .collect()
}

/// Grade a teammate's ask, as Claude Code answers once with
/// `--output-format json`: the first `grades` entry whose `contains` is in
/// the prompt, with the prompt's own mark put in, or its `raw` text as it
/// is. Records what it was started with, and what it was asked.
fn grade(args: &[String], script: &Value) {
    let mut prompt = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
    let leaked: Vec<String> = std::env::vars()
        .map(|(name, _)| name)
        .filter(|n| n.starts_with("DISPATCH_") && n != "DISPATCH_FAKE_SCRIPT")
        .collect();
    super::record(
        script,
        &json!({ "argv": args, "prompt": prompt, "leaked": leaked }),
    );
    let mark = prompt
        .strip_prefix("Mark: ")
        .and_then(|rest| rest.lines().next())
        .unwrap_or_default();
    let Some(case) = script["grades"].as_array().into_iter().flatten().find(|c| {
        c["contains"]
            .as_str()
            .is_some_and(|text| prompt.contains(text))
    }) else {
        emit(&json!({ "type": "result", "is_error": true, "result": "no grade scripted" }));
        return;
    };
    if let Some(ms) = case["waitMs"].as_u64() {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let said = case["raw"].as_str().map_or_else(
        || {
            let mut form = case["grade"].clone();
            form["mark"] = Value::from(mark);
            form.to_string()
        },
        str::to_owned,
    );
    emit(
        &json!({ "type": "result", "is_error": false, "result": said,
                  "total_cost_usd": 0.002 }),
    );
}

/// Compact the context, as Claude Code does: what `PreCompact` prints is how
/// to summarize, and each `SessionStart` hook for `compact` adds its text.
/// They end in any order; here, the last first.
fn compact(settings: &Value, script: &Value, how: &Value, session: &str) {
    let run = |event: &str| -> Vec<String> {
        let hooks = settings["hooks"][event][0]["hooks"].as_array();
        let commands = hooks.into_iter().flatten().rev();
        commands
            .filter_map(|h| h["command"].as_str())
            .map(|c| sh(&format!("{c} </dev/null")).1)
            .collect()
    };
    let status = |more: Value| {
        let mut line = json!({ "type": "system", "subtype": "status", "session_id": session });
        for (k, v) in more.as_object().into_iter().flatten() {
            line[k] = v.clone();
        }
        emit(&line);
    };
    status(json!({ "status": "compacting" }));
    if how == "failed" {
        status(
            json!({ "status": null, "compact_result": "failed", "compact_error": "API Error: 500" }),
        );
        return;
    }
    super::heard(script, "PreCompact", run("PreCompact").concat().trim());
    if how != "deaf" {
        for out in run("SessionStart") {
            let answer: Value = serde_json::from_str(out.trim()).unwrap_or_default();
            if let Some(text) = answer["hookSpecificOutput"]["additionalContext"].as_str() {
                super::heard(script, "SessionStart", text);
            }
        }
    }
    status(json!({ "status": null, "compact_result": "success" }));
    emit(
        &json!({ "type": "system", "subtype": "compact_boundary", "session_id": session,
        "compact_metadata": { "trigger": "auto", "pre_tokens": 1000 } }),
    );
}

/// Answer each message on stdin in turn, as one Claude Code process does
/// until its input closes: one session, its cost a running total. The
/// script is read again for each, so a test can change it between turns.
pub fn run(args: &[String], script: fn() -> Value) {
    if args
        .windows(2)
        .any(|w| w[0] == "--output-format" && w[1] == "json")
    {
        return grade(args, &script());
    }
    let mut spent = 0.0;
    let mut exit_delay = 0;
    let mut line = String::new();
    while std::io::stdin().lock().read_line(&mut line).unwrap_or(0) > 0 {
        let opening: Value = serde_json::from_str(&line).unwrap_or_default();
        line.clear();
        let prompt = said(&opening["message"]["content"]);
        let script = script();
        super::record(
            &script,
            &json!({ "argv": args, "mcpConfigs": mcp_configs(args) }),
        );
        if script["lostSession"] == true
            && let Some(id) = super::arg_after(args, "--resume")
        {
            emit(
                &json!({ "type": "result", "subtype": "error_during_execution",
                "is_error": true, "session_id": id,
                "errors": [format!("No conversation found with session ID: {id}")] }),
            );
            return;
        }
        spent += script["cost"].as_f64().unwrap_or(0.01);
        turn(args, &script, &prompt, spent);
        exit_delay = script["exitDelayMs"].as_u64().unwrap_or(0);
    }
    std::thread::sleep(std::time::Duration::from_millis(exit_delay));
}

/// A user message's words, as text or blocks; each image block is shown
/// as `[image <type>, <n> base64 chars]` after them.
fn said(content: &Value) -> String {
    let Some(blocks) = content.as_array() else {
        return content.as_str().unwrap_or_default().to_owned();
    };
    let mut words: Vec<String> = blocks
        .iter()
        .filter_map(|b| b["text"].as_str().map(str::to_owned))
        .collect();
    for b in blocks.iter().filter(|b| b["type"] == "image") {
        let source = &b["source"];
        words.push(format!(
            "[image {}, {} base64 chars]",
            source["media_type"].as_str().unwrap_or("?"),
            source["data"].as_str().map_or(0, str::len)
        ));
    }
    words.join("\n")
}

/// One message's answer. `spent` is the process's cost so far, this turn's
/// included.
fn turn(args: &[String], script: &Value, prompt: &str, spent: f64) {
    let prompt = prompt.to_owned();
    let settings: Value = super::arg_after(args, "--settings")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mcp_config: Value = super::arg_after(args, "--mcp-config")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let session = super::arg_after(args, "--resume")
        .unwrap_or_else(|| format!("fake-session-{}", std::process::id()));
    if let Some(ms) = script["startDelayMs"].as_u64() {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    emit(&json!({ "type": "system", "subtype": "init", "session_id": session, "model": "fake" }));
    if script["echoPrompt"] == true {
        say(&format!("prompt: {prompt}"));
    }
    let (steps, review) = plan(script, &prompt);
    let mut mcp: Option<Mcp> = None;
    for step in &steps {
        if let Some(tool) = step["mcp"].as_str() {
            call_tool(&settings, &mcp_config, &mut mcp, step, tool, &prompt);
        }
        if let Some(method) = step["core"].as_str() {
            call_core(&mcp_config, method, &step["params"]);
        }
        if let Some(ms) = step["sleepMs"].as_u64() {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if step.get("compact").is_some() {
            compact(&settings, script, &step["compact"], &session);
        }
        if let Some(text) = step["say"].as_str() {
            say(text);
        }
        if step.get("write").is_some() || step.get("tool").is_some() {
            let (tool, mut input) = tool_of(step);
            emit(&json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "id": "toolu_fake", "name": tool, "input": input }] } }));
            let mut verdict = hook(&settings, &tool, &mut input);
            if verdict.is_none() && step["ask"] == true {
                verdict = Some(approve(&mut mcp, &mcp_config, &tool, &input));
            }
            let (allowed, why) = verdict.unwrap_or((true, String::new()));
            if allowed && tool == "Bash" {
                shell(&settings, input["command"].as_str().unwrap_or_default());
            } else if allowed {
                perform(step);
                if tool == "Read"
                    && let Some(path) = input["file_path"].as_str()
                {
                    let text = std::fs::read_to_string(path).unwrap_or_default();
                    say(&format!("read {path}: {text}"));
                }
            } else {
                emit(&json!({ "type": "user", "message": { "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_fake", "is_error": true, "content": why }] } }));
            }
        }
        if let Some(m) = step["commit"].as_str() {
            commit(m);
        }
    }
    if review.is_none() {
        super::state_done(script, &steps);
    }
    // Each call reports its own usage, mostly cache; the result sums them.
    let mut summed = 0;
    for tokens in super::calls(script) {
        let fresh = tokens / 10;
        emit(
            &json!({ "type": "assistant", "parent_tool_use_id": null, "message": {
            "content": [], "usage": { "input_tokens": fresh, "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": tokens - fresh, "output_tokens": 50 } } }),
        );
        summed += tokens + 50;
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
        "total_cost_usd": spent, "num_turns": script["turns"].as_u64().unwrap_or(1) });
    if summed > 0 {
        result["usage"] = json!({ "input_tokens": summed });
    }
    if let Some(window) = script["window"].as_u64() {
        result["modelUsage"] =
            json!({ "fake": { "inputTokens": summed, "contextWindow": window } });
    }
    emit(&result);
}
