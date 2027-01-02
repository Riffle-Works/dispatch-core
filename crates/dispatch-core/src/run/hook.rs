//! `dispatch-core run-hook`: Claude Code's `PreToolUse` hook in a run.
//!
//! It sees every tool call before it runs and asks the core about the floor
//! and the worktree, waiting for a person when one is asked. A write outside
//! the task's declared files is recorded onto the task, never held. It prints
//! a decision, or nothing to leave the call to Claude Code's own flow, and
//! any words its person sent the agent mid-turn (`run.heard`).
//!
//! When it cannot learn the decision it denies the call: a hook that fails
//! without one leaves the call to go ahead, and in a run that bypasses
//! Claude Code's own prompts nothing else would ask.

use std::io::Read;

use kernel::rpc::RpcError;
use serde_json::Value;

use super::link::{Link, Told, Verdict, decide};
use crate::paths::Paths;

/// What a call comes to when the core could not say.
fn undecided(err: &RpcError) -> Verdict {
    Verdict::Deny(format!(
        "Dispatch could not decide on this call, so it did not run: {} {}",
        err.message, err.hint
    ))
}

/// The call Claude Code describes on stdin. One that cannot be read, or
/// names no tool, is not one the core could decide on.
fn asked(raw: std::io::Result<String>) -> Result<Value, RpcError> {
    let raw = raw.map_err(|e| RpcError::invalid_params(format!("read the call: {e}.")))?;
    let input: Value = serde_json::from_str(&raw)
        .map_err(|e| RpcError::invalid_params(format!("the call is not valid JSON: {e}.")))?;
    if input["tool_name"].as_str().is_none_or(str::is_empty) {
        return Err(RpcError::invalid_params("the call names no tool."));
    }
    Ok(input)
}

/// What the core says of the call, and any words its person sent the agent.
fn answer(
    paths: Result<Paths, RpcError>,
    input: &Value,
) -> Result<(Verdict, Option<String>), RpcError> {
    let mut link = Link::new(paths?);
    let tool = input["tool_name"].as_str().unwrap_or_default();
    // Claude Code names these to its hooks, and only the call's id to its
    // permission prompt.
    let told = Told {
        scratchpad: input["scratchpad_dir"].as_str(),
        cwd: input["cwd"].as_str(),
        call: input["tool_use_id"].as_str(),
    };
    let verdict = decide(&mut link, tool, &input["tool_input"], "hook", told, |_| {})?;
    // What the person said mid-turn reaches the agent with this call; a
    // core that cannot say leaves the call as decided.
    let heard = link.call("run.heard", &serde_json::json!({})).ok();
    let context = heard.and_then(|h| h["context"].as_str().map(str::to_owned));
    Ok((verdict, context))
}

/// Answer the hook. `paths` may be what failed: that denies the call too.
pub fn run(paths: Result<Paths, RpcError>) {
    let mut raw = String::new();
    let read = std::io::stdin().read_to_string(&mut raw).map(|_| raw);
    let (verdict, context) = asked(read)
        .and_then(|input| answer(paths, &input))
        .unwrap_or_else(|e| (undecided(&e), None));
    let (decision, instead) = match &verdict {
        Verdict::Allow(input) => (Some((true, "a person approved this")), input.as_ref()),
        Verdict::Deny(why) => (Some((false, why.as_str())), None),
        Verdict::Pass => (None, None),
    };
    if let Some(out) = runner::claude::hook_answer(decision, instead, context.as_deref()) {
        println!("{out}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_the_core_cannot_decide_on_is_denied_with_why() {
        let err = RpcError::not_found("no run `r-1`").hint("Start it again.");
        let Verdict::Deny(why) = undecided(&err) else {
            panic!("it must not go ahead");
        };
        assert!(
            why.contains("did not run") && why.contains("no run `r-1`"),
            "{why}"
        );
    }

    #[test]
    fn a_call_that_cannot_be_read_is_not_taken_for_no_call() {
        let call = |raw: &str| asked(Ok(raw.to_owned()));
        assert!(call(r#"{"tool_name":"Bash","tool_input":{}}"#).is_ok());
        // Half a character, as JavaScript writes one.
        assert!(call(r#"{"tool_name":"Bash","tool_input":{"command":"\ud83d"}}"#).is_err());
        assert!(call("").is_err());
        assert!(call(r#"{"tool_input":{}}"#).is_err());
        assert!(asked(Err(std::io::Error::other("gone"))).is_err());
    }
}
