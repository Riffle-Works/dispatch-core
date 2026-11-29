//! Telling an agent it has mail: a footer on tool results, and output for
//! agent hooks (`dispatch-core mcp hook <client> <event>`). The wording is
//! today's (`packages/mcp/src/unread.ts`, `hook.ts`).

use serde_json::{Value, json};

/// Senders named in the line before "and N more".
const SHOWN: usize = 3;

/// `[dispatch] 2 unread (from human:wyat). Call inbox_read.`, or `None`
/// with nothing unread.
pub fn line(unread: &Value) -> Option<String> {
    let count = unread["count"].as_u64().filter(|c| *c > 0)?;
    let from: Vec<&str> = unread["from"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let shown = &from[..from.len().min(SHOWN)];
    let more = from.len() - shown.len();
    let senders = if shown.is_empty() {
        String::new()
    } else if more > 0 {
        format!(" (from {} and {more} more)", shown.join(", "))
    } else {
        format!(" (from {})", shown.join(", "))
    };
    // Someone held up by this agent is said first: it is the news.
    let waits = match unread["blocking"].as_u64().unwrap_or(0) {
        0 => String::new(),
        1 => ", 1 waits on your answer".to_owned(),
        n => format!(", {n} wait on your answer"),
    };
    Some(format!(
        "[dispatch] {count} unread{waits}{senders}. Call inbox_read."
    ))
}

/// What a hook prints, if anything. `input` is what the agent wrote to the
/// hook's stdin (`tool_name`, `stop_hook_active`).
pub fn hook_output(client: &str, event: &str, input: &Value, unread: &Value) -> Option<Value> {
    let line = line(unread)?;
    if matches!(event, "Stop" | "AfterAgent") {
        let direct = unread["direct"].as_u64().unwrap_or(0);
        if direct == 0 || input["stop_hook_active"] == true {
            return None;
        }
        let decision = if client.starts_with("gemini") {
            "deny"
        } else {
            "block"
        };
        return Some(
            json!({ "decision": decision, "reason": format!("{line} Read it before you finish.") }),
        );
    }
    let tool = input["tool_name"].as_str().unwrap_or("");
    if tool.starts_with("mcp__dispatch") {
        return None;
    }
    Some(json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": line } }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unread(count: u64, direct: u64, from: &[&str]) -> Value {
        json!({ "count": count, "direct": direct, "from": from })
    }

    #[test]
    fn the_line_names_up_to_three_senders() {
        assert_eq!(line(&unread(0, 0, &[])), None);
        assert_eq!(
            line(&unread(1, 1, &["human:me"])).unwrap(),
            "[dispatch] 1 unread (from human:me). Call inbox_read."
        );
        assert_eq!(
            line(&unread(5, 5, &["a", "b", "c", "d", "e"])).unwrap(),
            "[dispatch] 5 unread (from a, b, c and 2 more). Call inbox_read."
        );
        // A blocking question among them is said: someone is held up.
        let mut held_up = unread(2, 2, &["agent:me/t2"]);
        held_up["blocking"] = json!(1);
        assert_eq!(
            line(&held_up).unwrap(),
            "[dispatch] 2 unread, 1 waits on your answer (from agent:me/t2). Call inbox_read."
        );
    }

    #[test]
    fn a_stop_hook_blocks_only_for_direct_mail_and_only_once() {
        let mail = unread(1, 1, &["human:me"]);
        let out = hook_output("claude-code", "Stop", &json!({}), &mail).unwrap();
        assert_eq!(out["decision"], "block");
        assert_eq!(
            hook_output("gemini", "AfterAgent", &json!({}), &mail).unwrap()["decision"],
            "deny"
        );
        assert_eq!(
            hook_output(
                "claude-code",
                "Stop",
                &json!({ "stop_hook_active": true }),
                &mail
            ),
            None
        );
        assert_eq!(
            hook_output("claude-code", "Stop", &json!({}), &unread(1, 0, &["x"])),
            None
        );
    }

    #[test]
    fn other_hooks_add_context_except_after_dispatchs_own_tools() {
        let mail = unread(2, 1, &["a"]);
        let out = hook_output(
            "claude-code",
            "PostToolUse",
            &json!({ "tool_name": "Bash" }),
            &mail,
        )
        .unwrap();
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let own = json!({ "tool_name": "mcp__dispatch__inbox_read" });
        assert_eq!(hook_output("claude-code", "PostToolUse", &own, &mail), None);
        assert_eq!(
            hook_output("claude-code", "PostToolUse", &json!({}), &unread(0, 0, &[])),
            None
        );
    }
}
