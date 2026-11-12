//! What a memory entry is, and the checks a value passes before it is
//! admitted. Ported from the old daemon's `packages/memory`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const TITLE_BYTES: usize = 200;
pub const BODY_BYTES: usize = 8192;
pub const APPLIES_TO: usize = 50;
pub const REASON_BYTES: usize = 500;

/// What kind of lesson an entry is. The kind decides how early a run sees
/// it: constraints and hazards first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Preference,
    Convention,
    Constraint,
    Hazard,
    Decision,
    Fact,
    Reference,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Preference => "preference",
            Kind::Convention => "convention",
            Kind::Constraint => "constraint",
            Kind::Hazard => "hazard",
            Kind::Decision => "decision",
            Kind::Fact => "fact",
            Kind::Reference => "reference",
        }
    }

    /// 3 for what must not be missed, 2 for choices made, 1 for facts.
    pub fn class(self) -> u8 {
        match self {
            Kind::Constraint | Kind::Hazard => 3,
            Kind::Decision | Kind::Convention | Kind::Preference => 2,
            Kind::Fact | Kind::Reference => 1,
        }
    }
}

/// Team entries travel in the project's line; personal ones stay on this
/// machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Team,
    Personal,
}

/// How far an entry is trusted: written by a person, an agent's lesson a
/// person confirmed, or an agent's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    Human,
    Confirmed,
    Agent,
}

impl Trust {
    pub fn order(self) -> u8 {
        match self {
            Trust::Human => 3,
            Trust::Confirmed => 2,
            Trust::Agent => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Forgotten,
    Superseded,
}

/// One lesson.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// `mem-` and sixteen hex digits.
    pub id: String,
    /// `#` and eight characters, what a person types.
    pub handle: String,
    pub scope: Scope,
    pub kind: Kind,
    pub title: String,
    pub body: String,
    /// Team entries only: the milestone (or task) it applies under.
    pub milestone: Option<String>,
    /// Team entries only: the tasks it applies to; empty for all.
    pub applies_to: Vec<String>,
    /// Personal entries only: the project it is narrowed to; none for all.
    pub project: Option<String>,
    pub author: String,
    pub trust: Trust,
    pub status: Status,
    pub reason: Option<Reason>,
    pub pinned: bool,
    pub supersedes: Option<String>,
    pub superseded_by: Option<String>,
    /// Where it came from, such as `claude:<path>` for an imported file.
    pub origin: Option<String>,
    /// The proposal it was approved from.
    pub proposal: Option<String>,
    pub decided_by: Option<String>,
    /// Bumped on every change.
    pub rev: u32,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl Entry {
    /// Written by an agent and not checked by a person.
    pub fn unreviewed(&self) -> bool {
        self.trust == Trust::Agent
    }
}

/// The longest prefix of `text` within `max` bytes, on a character
/// boundary.
pub fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// SHA-256, hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// What a person types for an entry: `#` and eight Crockford base-32
/// characters from the first 40 bits of the id's SHA-256.
pub fn handle(id: &str) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let digest = Sha256::digest(id.as_bytes());
    let bits = digest[..5]
        .iter()
        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
    let mut out = String::from("#");
    for shift in (0..=35).rev().step_by(5) {
        let i = usize::try_from((bits >> shift) & 31).unwrap_or(0);
        out.push(char::from(ALPHABET[i]));
    }
    out
}

/// The same lesson twice has the same hash: kind, title and body.
pub fn content_hash(kind: Kind, title: &str, body: &str) -> String {
    let text = serde_json::json!([kind.word(), title, body]).to_string();
    sha256_hex(text.as_bytes())
}

fn one_line(name: &str, text: &str, max: usize) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("a {name} is needed"));
    }
    if text.len() > max {
        return Err(format!("a {name} is at most {max} bytes"));
    }
    if text.contains(['\n', '\r']) {
        return Err(format!("a {name} is one line"));
    }
    Ok(text.to_owned())
}

/// A title: one line, 1 to 200 bytes.
pub fn check_title(title: &str) -> Result<String, String> {
    one_line("title", title, TITLE_BYTES)
}

pub fn check_reason(reason: &str) -> Result<String, String> {
    one_line("reason", reason, REASON_BYTES)
}

/// A body: at most 8 KiB. Long-form belongs in docs.
pub fn check_body(body: &str) -> Result<(), String> {
    if body.len() > BODY_BYTES {
        return Err(format!(
            "a memory body is at most {BODY_BYTES} bytes; long-form belongs in a doc"
        ));
    }
    Ok(())
}

/// What a scope may hold: preferences are personal, conventions shared;
/// a milestone and tasks only on team entries, a project only on personal.
pub fn check_shape(
    scope: Scope,
    kind: Kind,
    milestone: Option<&str>,
    applies_to: &[String],
    project: Option<&str>,
) -> Result<(), String> {
    match scope {
        Scope::Personal if kind == Kind::Convention => {
            Err("a convention is shared; save it to the team".into())
        }
        Scope::Personal if milestone.is_some() || !applies_to.is_empty() => {
            Err("a personal entry has no milestone or tasks; narrow it to a project instead".into())
        }
        Scope::Team if kind == Kind::Preference => {
            Err("a preference is personal; save it with scope personal".into())
        }
        Scope::Team if project.is_some() => {
            Err("a team entry belongs to its project already".into())
        }
        _ if applies_to.len() > APPLIES_TO => Err(format!("at most {APPLIES_TO} tasks")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_eight_crockford_characters() {
        let h = handle("mem-0123456789abcdef");
        assert_eq!(h.len(), 9);
        assert!(h.starts_with('#'));
        assert!(
            h[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
        );
        assert!(!h.contains(['I', 'L', 'O', 'U']));
        assert_eq!(h, handle("mem-0123456789abcdef"));
    }

    #[test]
    fn scopes_hold_what_they_may() {
        assert!(check_shape(Scope::Personal, Kind::Convention, None, &[], None).is_err());
        assert!(check_shape(Scope::Team, Kind::Preference, None, &[], None).is_err());
        assert!(check_shape(Scope::Team, Kind::Fact, None, &[], Some("p")).is_err());
        assert!(check_shape(Scope::Personal, Kind::Fact, Some("e-1"), &[], None).is_err());
        assert!(
            check_shape(
                Scope::Team,
                Kind::Hazard,
                Some("e-1"),
                &["t-1".into()],
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn titles_are_one_line() {
        assert!(check_title("a\nb").is_err());
        assert_eq!(check_title(" ok ").unwrap(), "ok");
        assert!(check_body(&"x".repeat(BODY_BYTES + 1)).is_err());
    }
}
