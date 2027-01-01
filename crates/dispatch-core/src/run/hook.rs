//! `dispatch-core run-hook`: Claude Code's `PreToolUse` hook in a run.
//!
//! It sees every tool call before it runs and asks the core about the floor
//! and the worktree, waiting for a person when one is asked. A write outside
//! the task's declared files is recorded onto the task, never held. It prints
//! a decision, or nothing to leave the call to Claude Code's own flow, and
//! any words its person sent the agent mid-turn (`run.heard`).

use std::io::Read;

use kernel::rpc::RpcError;
use serde_json::Value;

use super::link::{Link, Verdict, decide};
use crate::paths::Paths;

pub fn run(paths: Paths) -> Result<(), RpcError> {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: Value = serde_json::from_str(&raw).unwrap_or_default();
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let mut link = Link::new(paths);
    // Claude Code names the session's scratchpad to its hooks.
    let pad = input["scratchpad_dir"].as_str();
    let verdict = decide(&mut link, tool, &input["tool_input"], "hook", pad, |_| {})?;
    let (decision, instead) = match &verdict {
        Verdict::Allow(input) => (Some((true, "a person approved this")), input.as_ref()),
        Verdict::Deny(why) => (Some((false, why.as_str())), None),
        Verdict::Pass => (None, None),
    };
    // What the person said mid-turn reaches the agent with this call; a
    // core that cannot say leaves the call as decided.
    let heard = link.call("run.heard", &serde_json::json!({})).ok();
    let context = heard.as_ref().and_then(|h| h["context"].as_str());
    if let Some(out) = runner::claude::hook_answer(decision, instead, context) {
        println!("{out}");
    }
    Ok(())
}
