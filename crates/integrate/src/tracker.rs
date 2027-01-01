//! What the sync needs from Linear or GitHub, behind one trait, so the
//! engine and its tests never touch the network.
//!
//! Values cross this boundary in a canonical form both sides map to:
//! `title` and `body` text, `status` (a Linear state name, or `open` or
//! `closed` on GitHub), `priority` (Linear's 0 to 4), `labels` (sorted,
//! lowercase names) and `assignee` (the remote user's id or login). On
//! Linear also `estimate` (a number or null), `dueDate` (`YYYY-MM-DD` or
//! null), `cycle` (the cycle's number or null), `archived`, `parent` and
//! `duplicateOf` (an issue id or null), `blockedBy` and `relatedTo`
//! (sorted issue ids).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::merge::Values;

/// Which service.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Linear,
    Github,
}

impl Provider {
    pub fn word(self) -> &'static str {
        match self {
            Provider::Linear => "linear",
            Provider::Github => "github",
        }
    }

    /// Whether an issue id has the service's shape: a GitHub issue number
    /// is digits; a Linear id is a UUID. Anything else is never put in a
    /// request.
    pub fn valid_id(self, id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 64
            && match self {
                Provider::Github => id.bytes().all(|b| b.is_ascii_digit()),
                Provider::Linear => id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            }
    }

    /// The fields this service syncs.
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Provider::Linear => &[
                "title",
                "body",
                "status",
                "priority",
                "labels",
                "assignee",
                "estimate",
                "dueDate",
                "cycle",
                "archived",
                "parent",
                "blockedBy",
                "relatedTo",
                "duplicateOf",
            ],
            Provider::Github => &["title", "body", "status", "labels", "assignee"],
        }
    }

    /// The fields that may push when a pair has no base yet.
    pub fn first_contact(self) -> &'static [&'static str] {
        &["title", "body", "status", "priority"]
    }
}

/// An issue as the sync sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// The stable id: Linear's UUID, or GitHub's issue number.
    pub id: String,
    /// What a person reads: `ENG-12` or `#12`.
    pub key: String,
    pub url: String,
    /// RFC 3339.
    pub updated_at: String,
    pub values: Values,
    /// Archived (Linear) or deleted from view.
    pub archived: bool,
    /// Fields whose list the read cut short: left alone this time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub truncated: Vec<String>,
}

/// A workflow state and its type (`backlog`, `unstarted`, `started`,
/// `completed`, `canceled`, `triage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct State {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// A comment on an issue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: String,
    pub body: String,
    pub author: String,
}

/// A comment as a team-wide read gives it: with its issue and time.
#[derive(Debug, Clone, PartialEq)]
pub struct Remark {
    /// The issue's id.
    pub issue: String,
    pub created_at: String,
    pub comment: Comment,
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// The token was refused.
    Auth,
    /// Slow down until the time given (ms since the epoch), or a minute.
    RateLimit {
        retry_after_ms: Option<i64>,
    },
    Network,
    /// The service answered with an error.
    Api,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerError {
    pub kind: ErrorKind,
    pub message: String,
}

impl TrackerError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        TrackerError {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TrackerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type Result<T> = std::result::Result<T, TrackerError>;

/// Linear or GitHub Issues, as the sync uses them.
pub trait Tracker {
    fn provider(&self) -> Provider;

    /// Issues updated at or after `since` (all of them when `None`),
    /// oldest first. Archived ones are included, marked.
    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>>;

    /// Fresh copies of these issues. A missing one is left out.
    fn get(&self, ids: &[String]) -> Result<Vec<Issue>>;

    /// Create an issue with these canonical values.
    fn create(&self, values: &Values) -> Result<Issue>;

    /// Change these canonical values of an issue.
    fn update(&self, id: &str, values: &Values) -> Result<Issue>;

    fn comments(&self, id: &str) -> Result<Vec<Comment>>;

    /// Every comment of the team made at or after `since`, in a few calls
    /// whatever the number of issues. `None` from a service that reads
    /// comments only issue by issue.
    fn comments_since(&self, since: &str) -> Result<Option<Vec<Remark>>> {
        let _ = since;
        Ok(None)
    }

    fn add_comment(&self, id: &str, body: &str) -> Result<Comment>;

    /// Make sure the service has these labels, making the ones it lacks;
    /// answers the names it made. A service that takes any label name
    /// (GitHub makes them as it goes) makes none.
    fn ensure_labels(&self, names: &[String]) -> Result<Vec<String>> {
        let _ = names;
        Ok(Vec::new())
    }

    /// The team's workflow states with their types, in the service's
    /// order. A service without typed states has none.
    fn states(&self) -> Result<Vec<State>> {
        Ok(Vec::new())
    }
}
