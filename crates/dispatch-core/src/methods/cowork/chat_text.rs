//! One line of a Claude Code transcript, read for what was said: the
//! person's prompts and the agent's words, never tool calls, their output,
//! or what the program wrote into the conversation itself. Pure.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// Something said in a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Said {
    /// `person` or `agent`.
    pub who: String,
    pub text: String,
    /// When, as the transcript has it (ISO 8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// Text the program wrote as if typed: reminders, command echoes, notices.
fn machine_made(text: &str) -> bool {
    text.starts_with('<') || text.starts_with("Caveat:") || text.starts_with("[Request interrupted")
}

pub fn said(e: &Value) -> Option<Said> {
    let who = match e["type"].as_str()? {
        "user" => "person",
        "assistant" => "agent",
        _ => return None,
    };
    if e["isMeta"] == Value::Bool(true) || e["isSidechain"] == Value::Bool(true) {
        return None;
    }
    let content = &e["message"]["content"];
    let parts: Vec<&str> = match content.as_str() {
        Some(text) => vec![text],
        None => content
            .as_array()?
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect(),
    };
    let text = parts
        .into_iter()
        .map(str::trim)
        .filter(|t| !t.is_empty() && (who == "agent" || !machine_made(t)))
        .collect::<Vec<_>>()
        .join("\n\n");
    (!text.is_empty()).then(|| Said {
        who: who.into(),
        text,
        at: e["timestamp"].as_str().map(str::to_owned),
    })
}

/// The words of a search, lowercased.
pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether `text` holds every word, in any case.
pub fn holds(text: &str, words: &[String]) -> bool {
    let low = text.to_lowercase();
    words.iter().all(|w| low.contains(w.as_str()))
}

/// About `around` characters each side of the first word found, on one line.
pub fn snippet(text: &str, words: &[String], around: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    // Lowercased one character for one, so places line up.
    let low: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let at = words
        .iter()
        .filter_map(|w| {
            let w: Vec<char> = w.chars().collect();
            low.windows(w.len().max(1)).position(|x| x == w)
        })
        .min()
        .unwrap_or(0);
    let from = at.saturating_sub(around);
    let to = (at + around).min(chars.len());
    let mut out: String = chars[from..to].iter().collect();
    if from > 0 {
        out.insert(0, '…');
    }
    if to < chars.len() {
        out.push('…');
    }
    out
}

/// `text` cut to `most` characters.
pub fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_what_was_said_is_read() {
        let typed =
            json!({ "type": "user", "timestamp": "t1", "message": { "content": "Fix the bug" } });
        assert_eq!(
            said(&typed),
            Some(Said {
                who: "person".into(),
                text: "Fix the bug".into(),
                at: Some("t1".into())
            })
        );
        let agent = json!({ "type": "assistant", "message": { "content": [
            { "type": "thinking", "thinking": "hmm" }, { "type": "text", "text": "Done." },
            { "type": "tool_use", "name": "Bash", "input": { "command": "secret" } } ] } });
        assert_eq!(said(&agent).unwrap().text, "Done.");
        for not in [
            json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "content": "out" }] } }),
            json!({ "type": "user", "message": { "content": "<system-reminder>x</system-reminder>" } }),
            json!({ "type": "user", "isMeta": true, "message": { "content": "x" } }),
            json!({ "type": "assistant", "isSidechain": true, "message": { "content": [{ "type": "text", "text": "x" }] } }),
            json!({ "type": "ai-title", "aiTitle": "x" }),
        ] {
            assert_eq!(said(&not), None, "{not}");
        }
    }

    #[test]
    fn a_search_wants_every_word_in_any_case_and_shows_where() {
        let w = words("Rate  LIMIT");
        assert!(holds("the limit on our rate", &w));
        assert!(!holds("the limit", &w));
        assert_eq!(
            snippet("aaaa bbbb\ncccc LIMIT dddd eeee", &words("limit"), 6),
            "… cccc LIMIT …"
        );
        assert_eq!(
            snippet("İstanbul limit", &words("limit"), 50),
            "İstanbul limit"
        );
        assert_eq!(cut("héllo", 2), "hé…");
    }
}
