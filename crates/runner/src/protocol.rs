//! What an agent's protocol tells the run host, whichever agent it is.

use serde_json::Value;

/// One thing the agent's output means.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    /// A line for the run's log.
    Entry { kind: &'static str, text: String },
    /// The agent's own session or thread id, to resume it later.
    Session(String),
    /// What the agent reports it has used: cost and turns in total for
    /// this phase, tokens as the context's size at its latest model call,
    /// and the size of its model's context window.
    Usage {
        cost_usd: Option<f64>,
        turns: Option<u32>,
        tokens: Option<u64>,
        window: Option<u64>,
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
    /// The reply being written now (Claude's partial messages, the
    /// Overseer only): `Some` adds to it, `None` starts a new one.
    Typing(Option<String>),
    /// The agent compacted its context: it goes on in the same session, from
    /// a summary. `thread` and `turn` say where Codex is told what Dispatch
    /// keeps; Claude Code is told by its own hooks.
    Compacted {
        thread: Option<String>,
        turn: Option<String>,
    },
    /// The agent tried to compact its context and could not.
    CompactFailed(String),
    /// The agent refused what it was told after compacting.
    Unheard,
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

/// What an agent CLI says when its own sign-in has run out, lowercased.
const SIGNED_OUT: &[&str] = &[
    "could not be refreshed",
    "log out and sign in again",
    "sign in again",
    "log in again",
    "unauthorized (401)",
    "401 unauthorized",
    "please run /login",
    "invalid api key",
    "oauth token has expired",
    "not logged in",
];

/// The reason to give when an agent failed because its CLI's own sign-in
/// expired, read from what it said; `None` for any other failure.
pub fn signed_out(adapter: crate::model::Adapter, said: &str) -> Option<String> {
    let lower = said.to_lowercase();
    if !SIGNED_OUT.iter().any(|p| lower.contains(p)) {
        return None;
    }
    let how = match adapter {
        crate::model::Adapter::Codex => "run `codex logout && codex login`",
        crate::model::Adapter::Claude => "run `claude` and then `/login`",
        crate::model::Adapter::OneShot => "sign its CLI in again",
    };
    Some(format!(
        "the agent needs signing in again: {how}, then start the run again ({})",
        crate::text::inline(said.trim())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Adapter;

    #[test]
    fn an_expired_sign_in_says_how_to_sign_in_again() {
        let codex = signed_out(
            Adapter::Codex,
            "workspace routing discovery unauthorized (401)",
        )
        .unwrap();
        assert!(codex.contains("codex logout && codex login"), "{codex}");
        let refresh = "Your access token could not be refreshed. Please log out and sign in again.";
        assert!(signed_out(Adapter::Codex, refresh).is_some());
        let claude = signed_out(Adapter::Claude, "Invalid API key · Please run /login").unwrap();
        assert!(claude.contains("/login"), "{claude}");
        assert_eq!(signed_out(Adapter::Codex, "the tests failed"), None);
    }
}
