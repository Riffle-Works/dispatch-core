//! A stand-in for `claude` and `codex` in tests: it speaks their protocols
//! as `docs/decisions/agent-protocols.md` describes them, and plays a script
//! instead of calling a model. It never reaches the network.
//!
//! Started as `… -p … --output-format stream-json …` it is Claude Code: it
//! calls the `PreToolUse` hook from `--settings` before each tool, and the
//! permission prompt tool on the MCP server from `--mcp-config` when a step
//! asks. Started as `… app-server` it is Codex. Anything else is a one-shot
//! agent whose last argument is the prompt.
//!
//! The script is JSON at `$DISPATCH_FAKE_SCRIPT`: `work`, `fix` (lists of
//! steps), `reviews` (the findings object per review round), `reviewWhen`
//! (a list of `{"contains": [texts], "findings"}`: the first whose texts
//! are all in a review prompt is its answer, before `reviews`), `security`
//! (the security pass's findings object per round), `when` (a
//! list of `{"contains", "steps"}`: the first whose text is in the prompt
//! picks the steps), `cost`, `turns`, `calls` (each model call's context
//! size, in order: each is reported as that call's own usage, and a
//! Claude `result` carries their sum, as the real CLIs do), `tokens` (one
//! call of that size), `window` (its model's context window), `echoPrompt` (say the prompt first), `fail`,
//! `startDelayMs` (Claude Code says nothing at all for that long),
//! `exitDelayMs` (Claude Code takes that long to exit after its last turn, as
//! the real one does while it shuts its servers down), `record`
//! (a file it writes how it was started to: Claude Code's `argv` and each
//! `--mcp-config` it read, Codex's `thread/start` `config`). A step is
//! `{"say"}`, `{"write", "content", "ask"}`, `{"tool", "input", "ask"}`,
//! `{"mcp", "arguments", "ask"}` (call a tool on the `dispatch` MCP server
//! and say what it answered), `{"core", "params"}` (call a core method
//! with `dispatch-core call` as this session and say what came of it),
//! `{"compact"}` (compact the context: `true`, `"deaf"` to hear none of
//! what Dispatch keeps, or `"failed"`),
//! `{"commit"}` or `{"sleepMs"}`.
//! In a run, a turn ends by recording that it is done (`run.record`, kind
//! `status`), as an agent is asked to, unless one of its steps calls
//! `record_done` itself or is `{"silent": true}`, or the script is `silent`.
//! `heard` is a file it adds a JSON line to for each thing it is told
//! around a compaction: `{"event", "text"}`. `lostSession` has it find no
//! session to resume, as when its file is gone. `summary` is what Codex
//! answers `exec` with, the kinds of its events in order.
//! `scratchpadDir` at the top is the scratchpad it names to its hook.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

fn script() -> Value {
    std::env::var("DISPATCH_FAKE_SCRIPT")
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "work": [{ "say": "nothing to do" }] }))
}

/// Write `what` to the script's `record` file, when it names one.
fn record(script: &Value, what: &Value) {
    if let Some(path) = script["record"].as_str() {
        let _ = std::fs::write(path, what.to_string());
    }
}

/// Add what the agent was told at `event` to the script's `heard` file.
fn heard(script: &Value, event: &str, text: &str) {
    let Some(path) = script["heard"].as_str() else {
        return;
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{}", json!({ "event": event, "text": text }));
    }
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

/// Which steps the prompt calls for, and the review's answer if it is one.
fn plan(script: &Value, prompt: &str) -> (Vec<Value>, Option<String>) {
    let review = if prompt.starts_with("# Adversarial review") {
        Some("reviews")
    } else if prompt.starts_with("# Security review") {
        Some("security")
    } else {
        None
    };
    if let Some(key) = review {
        let round: usize = prompt
            .split("Round ")
            .nth(1)
            .and_then(|r| r.split('.').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let picked = (key == "reviews")
            .then(|| script["reviewWhen"].as_array())
            .flatten()
            .into_iter()
            .flatten()
            .find(|c| {
                c["contains"].as_array().is_some_and(|texts| {
                    texts
                        .iter()
                        .all(|t| t.as_str().is_some_and(|t| prompt.contains(t)))
                })
            });
        let findings = picked
            .map(|c| json!({ "findings": c["findings"] }))
            .or_else(|| script[key].get(round).cloned())
            .unwrap_or_else(|| json!({ "findings": [] }));
        let text = format!("I checked the diff.\n\n```json\n{findings}\n```\n");
        return (vec![json!({ "say": text })], Some(text));
    }
    let picked = script["when"].as_array().into_iter().flatten().find(|c| {
        c["contains"]
            .as_str()
            .is_some_and(|text| prompt.contains(text))
    });
    if let Some(case) = picked {
        return (case["steps"].as_array().cloned().unwrap_or_default(), None);
    }
    let key = if prompt.contains("## Fix round") {
        "fix"
    } else {
        "work"
    };
    let steps = script[key].as_array().cloned().unwrap_or_default();
    (steps, None)
}

fn sh(command: &str) -> (bool, String) {
    match Command::new(terminals::platform::program("/bin/sh"))
        .arg("-c")
        .arg(command)
        .output()
    {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(err) => (false, err.to_string()),
    }
}

/// Do what a tool step does, once it is allowed.
fn perform(step: &Value) {
    if let Some(path) = step["write"].as_str() {
        if let Some(dir) = std::path::Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, step["content"].as_str().unwrap_or_default());
    } else if step["tool"] == "Bash" {
        sh(step["input"]["command"].as_str().unwrap_or_default());
    }
}

/// End a run's turn as an agent is asked to: say it is done, unless the
/// script says so itself or keeps silent.
fn state_done(script: &Value, steps: &[Value]) {
    let own = |s: &Value| s["mcp"] == "record_done" || s["silent"] == true;
    if script["silent"] == true
        || script["fail"].is_string()
        || std::env::var_os("DISPATCH_RUN").is_none()
        || steps.iter().any(own)
    {
        return;
    }
    let Ok(me) = std::env::current_exe() else {
        return;
    };
    let status = json!({ "kind": "status", "entry": { "done": true } });
    let _ = Command::new(me.with_file_name("dispatch-core"))
        .args(["call", "run.record", &status.to_string()])
        .output();
}

fn commit(message: &str) {
    sh(&format!(
        "git add -A && git -c user.name=Fake -c user.email=fake@localhost commit -q -m '{}'",
        message.replace('\'', "")
    ));
}

/// A tool step as the agent would name it.
fn tool_of(step: &Value) -> (String, Value) {
    if let Some(path) = step["write"].as_str() {
        let full = std::env::current_dir().unwrap_or_default().join(path);
        let input = json!({ "file_path": full, "content": step["content"] });
        return ("Write".into(), input);
    }
    (
        step["tool"].as_str().unwrap_or("Bash").to_owned(),
        step["input"].clone(),
    )
}

/// Each model call's context size, from `calls` or the one `tokens`.
fn calls(script: &Value) -> Vec<u64> {
    match script["calls"].as_array() {
        Some(calls) => calls.iter().filter_map(Value::as_u64).collect(),
        None => script["tokens"].as_u64().into_iter().collect(),
    }
}

fn emit(line: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "app-server") {
        codex::run(&script());
    } else if args.get(1).is_some_and(|a| a == "exec") {
        codex::summarize(&script());
    } else if args.iter().any(|a| a == "--output-format") {
        claude::run(&args, script);
    } else {
        one_shot(&args, &script());
    }
}

fn one_shot(args: &[String], script: &Value) {
    let prompt = args.last().cloned().unwrap_or_default();
    let (steps, review) = plan(script, &prompt);
    for step in &steps {
        if let Some(text) = step["say"].as_str() {
            println!("{text}");
        }
        perform(step);
        if let Some(m) = step["commit"].as_str() {
            commit(m);
        }
    }
    if review.is_none() {
        state_done(script, &steps);
    }
    if review.is_none()
        && let Some(why) = script["fail"].as_str()
    {
        eprintln!("{why}");
        std::process::exit(1);
    }
}

/// A minimal MCP client for the permission prompt tool.
struct Mcp {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(config: &Value) -> Option<Mcp> {
        let server = &config["mcpServers"]["dispatch"];
        let mut child = Command::new(server["command"].as_str()?)
            .args(server["args"].as_array()?.iter().filter_map(Value::as_str))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        let mut mcp = Mcp {
            _child: child,
            stdin,
            stdout,
            id: 0,
        };
        mcp.call(
            "initialize",
            &json!({ "protocolVersion": "2025-06-18",
            "clientInfo": { "name": "claude-code" }, "capabilities": {} }),
        )?;
        let _ = writeln!(
            mcp.stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        );
        Some(mcp)
    }

    fn call(&mut self, method: &str, params: &Value) -> Option<Value> {
        self.id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.stdin, "{req}").ok()?;
        self.stdin.flush().ok()?;
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let msg: Value = serde_json::from_str(&line).ok()?;
            if msg["id"] == self.id {
                return Some(msg["result"].clone());
            }
        }
    }
}

mod claude;
mod codex;
