//! The status signal: OSC 7501, the Program Status Protocol that herdr reads.
//!
//! A program prints `ESC ] 7501 ; state=<word>[:key=value…] ST` and the core
//! keeps what it said, word for word. `title` and `msg` are base64. A report
//! with an `id` is a child record (a step inside the program); the core keeps
//! only the program's own (root) report for now.

use base64::Engine as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a program says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StatusState {
    /// It is running.
    Working,
    /// It needs a person.
    Blocked,
    /// It finished and nobody has looked yet.
    Done,
    /// It is waiting for input.
    Idle,
    /// It stopped on a failure.
    Error,
}

/// What a blocked program needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BlockedOn {
    Permission,
    Question,
    Auth,
}

/// One status report, as the program sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: StatusState,
    /// What it is blocked on, when blocked and it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockedOn>,
    /// 0 to 100, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// A short message, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The program's name for itself, such as `claude-code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// What one OSC 7501 sequence says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// A root report: the program's status is now this.
    Set(Status),
    /// `state=clear` for the root: the program has no status.
    Clear,
    /// A query or a child record: nothing for the core to keep.
    Ignored,
}

fn text(raw: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    (!text.is_empty()).then(|| text.chars().take(500).collect())
}

/// Parse the body of an OSC 7501 sequence: everything after `7501;`.
/// `None` when it is not a well-formed report.
pub fn parse(body: &str) -> Option<Report> {
    let mut state = None;
    let mut status = Status {
        state: StatusState::Idle,
        kind: None,
        progress: None,
        message: None,
        app: None,
    };
    let mut child = false;
    for field in body.split(':') {
        let (key, value) = field.split_once('=')?;
        match key {
            "state" => state = Some(value),
            "id" => child = !value.is_empty(),
            "kind" => {
                status.kind = serde_json::from_value(serde_json::Value::from(value)).ok();
            }
            "progress" => status.progress = value.parse().ok().filter(|p| *p <= 100),
            "msg" => status.message = text(value),
            "app" => status.app = Some(value.to_owned()).filter(|a| !a.is_empty()),
            _ => {}
        }
    }
    let state = state?;
    if child {
        return Some(Report::Ignored);
    }
    if state == "clear" {
        return Some(Report::Clear);
    }
    status.state = serde_json::from_value(serde_json::Value::from(state)).ok()?;
    if status.state != StatusState::Blocked {
        status.kind = None;
    }
    Some(Report::Set(status))
}

/// OSC parameters as `vt100` hands them over (split at `;`), if they are a
/// 7501 sequence.
pub fn from_osc(params: &[&[u8]]) -> Option<Report> {
    let (first, rest) = params.split_first()?;
    if *first != b"7501" {
        return None;
    }
    let body = rest
        .iter()
        .map(|p| String::from_utf8_lossy(p))
        .collect::<Vec<_>>()
        .join(";");
    if body == "?" {
        return Some(Report::Ignored);
    }
    parse(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_report_keeps_its_kind_progress_and_message() {
        let report =
            parse("state=blocked:kind=permission:progress=40:msg=QXBwbHk/:app=claude-code");
        assert_eq!(
            report,
            Some(Report::Set(Status {
                state: StatusState::Blocked,
                kind: Some(BlockedOn::Permission),
                progress: Some(40),
                message: Some("Apply?".into()),
                app: Some("claude-code".into()),
            }))
        );
    }

    #[test]
    fn clear_child_records_and_nonsense_are_told_apart() {
        assert_eq!(parse("state=clear"), Some(Report::Clear));
        assert_eq!(parse("state=working:id=build"), Some(Report::Ignored));
        assert_eq!(parse("state=dancing"), None);
        assert_eq!(parse("nonsense"), None);
        assert_eq!(from_osc(&[b"7501", b"?"]), Some(Report::Ignored));
        assert_eq!(from_osc(&[b"0", b"title"]), None);
    }

    #[test]
    fn a_kind_only_counts_when_blocked() {
        let Some(Report::Set(status)) = parse("state=working:kind=auth") else {
            panic!("a report");
        };
        assert_eq!(status.kind, None);
    }
}
