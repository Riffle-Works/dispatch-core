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

use super::link::{Link, Told, Verdict, decide};
use crate::paths::Paths;

pub fn run(paths: Paths) -> Result<(), RpcError> {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: Value = serde_json::from_str(&raw).unwrap_or_default();
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let mut link = Link::new(paths);
    // Claude Code names these to its hooks, and only the call's id to its
    // permission prompt.
    let told = Told {
        scratchpad: input["scratchpad_dir"].as_str(),
        cwd: input["cwd"].as_str(),
        call: input["tool_use_id"].as_str(),
    };
    let verdict = decide(&mut link, tool, &input["tool_input"], "hook", told, |_| {})?;
    let decision = match &verdict {
        Verdict::Allow => Some((true, "a person approved this")),
        Verdict::Deny(why) => Some((false, why.as_str())),
        Verdict::Pass => None,
    };
    // What the person said mid-turn reaches the agent with this call; a
    // core that cannot say leaves the call as decided.
    let heard = link.call("run.heard", &serde_json::json!({})).ok();
    let context = heard.as_ref().and_then(|h| h["context"].as_str());
    if let Some(out) = runner::claude::hook_answer(decision, context) {
        println!("{out}");
    }
    Ok(())
}
