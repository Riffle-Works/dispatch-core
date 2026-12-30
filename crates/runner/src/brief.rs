//! Runs in brief, for `run.list --brief`: what a list of runs shows, without
//! what only a run's own page needs (check output, the verdict, the files it
//! wrote, usage). A year of runs in full is tens of megabytes, more than the
//! relay carries to a phone in one message.
//!
//! A brief is a run's own JSON with fields left out, never renamed or
//! changed, so a client reads either with the same code.

use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::RunState;
use crate::security::Status;

/// A run in brief. `run.get` gives the whole run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunBrief {
    pub id: String,
    pub project: String,
    pub task: String,
    /// The agent's name.
    pub agent: String,
    pub state: RunState,
    /// Why the run stopped, failed, went to a person or is waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Its pull request, once opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PullBrief>,
    /// What the project's checks found the last time they ran, without what
    /// they printed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckBrief>,
    /// The last security pass on it: how bad each finding is, not what.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityBrief>,
    pub updated_at_ms: i64,
}

/// A run's pull request in brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PullBrief {
    pub number: u64,
    pub url: String,
}

/// One check's outcome in brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckBrief {
    pub name: String,
    pub ok: bool,
}

/// A security pass in brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityBrief {
    pub status: Status,
    pub findings: Vec<FindingBrief>,
}

/// One security finding in brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FindingBrief {
    /// `critical`, `high`, `medium` or `low`.
    pub severity: String,
}

/// Every run in brief, oldest first. The rest of each document is skipped
/// as it is read, never built.
pub fn list(conn: &Connection) -> Result<Vec<RunBrief>, RpcError> {
    let mut stmt = conn.prepare("SELECT data FROM runs ORDER BY n")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
        out.push(
            serde_json::from_str(raw)
                .map_err(|e| RpcError::internal(format!("a stored run: {e}")))?,
        );
    }
    Ok(out)
}

/// One brief as `run list --brief` prints it.
pub(crate) fn line(r: &Value) -> String {
    let word = |k: &str| r[k].as_str().unwrap_or("?").to_owned();
    let why = r["reason"].as_str().map(|why| format!("  ({why})"));
    format!(
        "{}  {}  {}  {}{}",
        word("id"),
        word("state"),
        word("task"),
        word("agent"),
        why.unwrap_or_default()
    )
}
