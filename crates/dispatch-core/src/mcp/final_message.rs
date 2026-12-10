//! An agent's final message at a turn's end, from what its `Stop` hook was
//! given, so the follow-ups in it are filed without the agent calling
//! anything.

use serde_json::Value;

/// The turn's final message: `last_assistant_message` when the agent says
/// it, else the last assistant text in the transcript at
/// `transcript_path` (read with `read`).
pub fn final_message(input: &Value, read: impl Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(text) = input["last_assistant_message"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
    {
        return Some(text.to_owned());
    }
    let transcript = read(input["transcript_path"].as_str()?)?;
    transcript.lines().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        if entry["type"] != "assistant" {
            return None;
        }
        let text: Vec<&str> = entry["message"]["content"]
            .as_array()?
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect();
        (!text.is_empty()).then(|| text.join("\n"))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_hook_input_wins_and_the_transcript_is_the_fallback() {
        let said = json!({ "last_assistant_message": "## Follow-ups\n- a" });
        assert_eq!(
            final_message(&said, |_| None).as_deref(),
            Some("## Follow-ups\n- a")
        );
        let transcript = [
            json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "old" }] } }),
            json!({ "type": "user", "message": { "content": "go" } }),
            json!({ "type": "assistant", "message": { "content": [
                { "type": "text", "text": "new" },
                { "type": "tool_use", "name": "x" }
            ] } }),
            json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "y" }] } }),
        ]
        .map(|v| v.to_string())
        .join("\n");
        let input = json!({ "transcript_path": "/t.jsonl" });
        assert_eq!(
            final_message(&input, |p| (p == "/t.jsonl").then(|| transcript.clone())).as_deref(),
            Some("new")
        );
        assert_eq!(final_message(&json!({}), |_| None), None);
    }
}
