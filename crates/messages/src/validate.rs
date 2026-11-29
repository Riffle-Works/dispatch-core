//! What a message must be before it is sent: checks that need nothing but
//! the message itself. Limits are today's (`packages/protocol/src/envelope.ts`).

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::store::Kind;

pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_DATA_BYTES: usize = 64 * 1024;
pub const MAX_RECIPIENTS: usize = 50;
pub const MAX_CHOICES: usize = 20;
pub const MAX_LABEL_BYTES: usize = 200;
/// What a handoff is answered with when it names no choices.
pub const HANDOFF_CHOICES: [&str; 2] = ["accept", "decline"];

/// A message as a sender writes it.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Draft {
    /// Addresses: `agent:<operator>/<name>`, `human:<handle>`, `channel:<name>`,
    /// `run:<id>` for a run's agent, `ext:<gateway>/<name>` for someone a
    /// gateway speaks for; a teammate's `agent:<device>/<session>` or
    /// `human:<device>`.
    pub to: Vec<String>,
    pub body: String,
    /// `message` (default), `question`, `answer`, `handoff` or `notice`.
    pub kind: Option<Kind>,
    /// The message this replies to; it joins that thread.
    pub reply_to: Option<String>,
    /// Structured data, at most 64 KiB as JSON.
    pub data: Option<Value>,
    #[serde(default)]
    pub urgent: bool,
    /// The sender waits for an answer (questions and handoffs only).
    #[serde(default)]
    pub blocking: bool,
    /// The answers a question allows.
    pub choices: Option<Vec<String>>,
    /// The answer picked, on an answer to a question with choices.
    pub choice: Option<String>,
    /// A deadline, in milliseconds since 1970: a delivery still unread then
    /// becomes `expired`, and you are told.
    pub expires_at_ms: Option<i64>,
    /// Your own name for this send, one line. Sending again under the same
    /// key returns the first message instead of making a second, so a call
    /// that timed out can be repeated safely.
    pub key: Option<String>,
    /// For a gateway's session only: the name it speaks as,
    /// `ext:<gateway>/<name>`. The message is from that address.
    #[serde(rename = "as")]
    pub speaking_as: Option<String>,
}

fn single_line(s: &str, field: &str) -> Result<(), RpcError> {
    if s.is_empty() || s.len() > MAX_LABEL_BYTES || s.chars().any(char::is_control) {
        return Err(RpcError::invalid_params(format!(
            "{field}: one line of 1 to {MAX_LABEL_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Check a draft on its own; returns its kind and choices as they will be
/// stored (a handoff gets `accept`/`decline`).
pub fn check(draft: &Draft) -> Result<(Kind, Option<Vec<String>>), RpcError> {
    let kind = draft.kind.unwrap_or(Kind::Message);
    if draft.to.is_empty() {
        return Err(RpcError::invalid_params("to: name at least one recipient"));
    }
    if draft.to.len() > MAX_RECIPIENTS {
        return Err(RpcError::invalid_params(format!(
            "to: at most {MAX_RECIPIENTS} recipients"
        )));
    }
    if draft.body.len() > MAX_BODY_BYTES {
        return Err(RpcError::invalid_params("body: at most 64 KiB"));
    }
    if draft
        .data
        .as_ref()
        .is_some_and(|d| d.to_string().len() > MAX_DATA_BYTES)
    {
        return Err(RpcError::invalid_params("data: at most 64 KiB as JSON"));
    }
    let asks = matches!(kind, Kind::Question | Kind::Handoff);
    if draft.blocking && !asks {
        return Err(RpcError::invalid_params(
            "blocking: only a question or a handoff can block",
        ));
    }
    let choices = match (&draft.choices, kind) {
        (Some(_), _) if !asks => {
            return Err(RpcError::invalid_params(
                "choices: only a question or a handoff has choices",
            ));
        }
        (Some(choices), _) => {
            if choices.is_empty() || choices.len() > MAX_CHOICES {
                return Err(RpcError::invalid_params(format!(
                    "choices: 1 to {MAX_CHOICES}"
                )));
            }
            for (i, c) in choices.iter().enumerate() {
                single_line(c, "choices")?;
                if choices[..i].contains(c) {
                    return Err(RpcError::invalid_params(format!("choices: `{c}` twice")));
                }
            }
            Some(choices.clone())
        }
        (None, Kind::Handoff) => Some(HANDOFF_CHOICES.iter().map(|c| (*c).into()).collect()),
        (None, _) => None,
    };
    if let Some(choice) = &draft.choice {
        if kind != Kind::Answer {
            return Err(RpcError::invalid_params("choice: only an answer picks one"));
        }
        single_line(choice, "choice")?;
    }
    if let Some(key) = &draft.key {
        single_line(key, "key")?;
    }
    if kind == Kind::Answer && draft.reply_to.is_none() {
        return Err(RpcError::invalid_params(
            "replyTo: an answer replies to a question",
        ));
    }
    Ok((kind, choices))
}

/// Check a draft's deadline against the clock: one already past is a
/// mistake, not a message to expire at once.
pub fn deadline(expires_at_ms: Option<i64>, now_ms: i64) -> Result<(), RpcError> {
    match expires_at_ms {
        Some(at) if at <= now_ms => Err(RpcError::invalid_params(format!(
            "expiresAtMs: {at} is already past (now is {now_ms})"
        ))
        .hint("A deadline is milliseconds since 1970, in the future.")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_is_in_the_future_and_a_key_is_one_line() {
        assert!(deadline(None, 10).is_ok());
        assert!(deadline(Some(11), 10).is_ok());
        assert!(deadline(Some(10), 10).is_err());
        let mut d = draft(Kind::Message);
        d.key = Some("retry-1".into());
        assert!(check(&d).is_ok());
        d.key = Some("two\nlines".into());
        assert!(check(&d).is_err());
        d.key = Some(String::new());
        assert!(check(&d).is_err());
    }

    fn draft(kind: Kind) -> Draft {
        Draft {
            to: vec!["human:me".into()],
            body: "hi".into(),
            kind: Some(kind),
            ..Draft::default()
        }
    }

    #[test]
    fn handoffs_default_to_accept_or_decline() {
        let (_, choices) = check(&draft(Kind::Handoff)).unwrap();
        assert_eq!(choices.unwrap(), ["accept", "decline"]);
    }

    #[test]
    fn only_questions_block_or_have_choices_and_only_answers_choose() {
        let mut d = draft(Kind::Message);
        d.blocking = true;
        assert!(check(&d).is_err());
        let mut d = draft(Kind::Message);
        d.choices = Some(vec!["a".into()]);
        assert!(check(&d).is_err());
        let mut d = draft(Kind::Question);
        d.choice = Some("a".into());
        assert!(check(&d).is_err());
        let mut d = draft(Kind::Question);
        d.choices = Some(vec!["a".into(), "a".into()]);
        assert!(check(&d).is_err(), "duplicate choices");
        assert!(
            check(&draft(Kind::Answer)).is_err(),
            "an answer needs replyTo"
        );
        assert!(
            check(&Draft {
                to: vec![],
                ..draft(Kind::Message)
            })
            .is_err()
        );
    }
}
