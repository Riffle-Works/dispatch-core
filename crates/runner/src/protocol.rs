//! What an agent's protocol tells the run host, whichever agent it is.

use serde_json::Value;

/// One thing the agent's output means.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    /// A line for the run's log.
    Entry { kind: &'static str, text: String },
    /// The agent's own session or thread id, to resume it later.
    Session(String),
    /// What the agent reports it has used, in total for this phase.
    Usage {
        cost_usd: Option<f64>,
        turns: Option<u32>,
        tokens: Option<u64>,
    },
    /// The agent asks to run a tool (Codex): answer with the adapter's
    /// `answer`, keyed by `id`.
    Ask {
        id: Value,
        tool: String,
        input: Value,
    },
    /// Write this line to the agent.
    Send(String),
    /// The phase is over.
    Done {
        ok: bool,
        result: Option<String>,
        error: Option<String>,
    },
}

/// A short one-line form of a tool's input for the log.
pub fn brief(input: &Value) -> String {
    let text = match input {
        Value::Object(map) => ["command", "file_path", "path", "pattern", "url"]
            .iter()
            .find_map(|k| map.get(*k).and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| input.to_string()),
        other => other.to_string(),
    };
    let one_line = crate::text::inline(&text);
    if one_line.chars().count() > 200 {
        format!("{}…", one_line.chars().take(200).collect::<String>())
    } else {
        one_line
    }
}
