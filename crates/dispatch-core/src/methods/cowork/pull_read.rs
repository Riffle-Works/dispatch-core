//! `gh pr view --json …`'s answer, read. Pure.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The fields asked of `gh pr view`.
pub const FIELDS: &str = "number,title,url,state,isDraft,mergeable,reviewDecision,\
                          autoMergeRequest,headRefOid,mergeStateStatus,statusCheckRollup";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CheckState {
    Running,
    Passed,
    Failed,
    /// Skipped or neutral: neither a pass nor a failure.
    Other,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// What its reviewers decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
    #[serde(rename = "review_required")]
    Required,
}

/// What GitHub would do if asked to merge now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Gate {
    /// Hold it back: a check or a review it requires is missing.
    Held,
    /// Merge it, even with checks still running or failed.
    Ready,
    /// It conflicts, or GitHub has not worked it out yet.
    Unknown,
}

fn gate(status: &Value) -> Gate {
    match status.as_str() {
        Some("BLOCKED" | "BEHIND") => Gate::Held,
        Some("CLEAN" | "HAS_HOOKS" | "UNSTABLE") => Gate::Ready,
        _ => Gate::Unknown,
    }
}

/// A branch's pull request on GitHub.
#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    pub draft: bool,
    /// Whether it conflicts with its base branch.
    pub conflicts: bool,
    /// What its reviewers decided, when GitHub says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    /// Whether GitHub will merge it by itself once its checks pass.
    pub auto_merge: bool,
    /// What GitHub would do if asked to merge now.
    pub gate: Gate,
    /// The commit its checks ran on.
    pub head: String,
    pub checks: Vec<Check>,
}

fn word(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_lowercase)
}

/// One entry of the rollup: an Actions check run, or an older commit status.
fn check(v: &Value) -> Check {
    let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let ended = word(&v["conclusion"]).or_else(|| word(&v["state"]));
    let state = match ended.as_deref() {
        Some("success") => CheckState::Passed,
        // One that was stopped before it finished has not passed either.
        Some(
            "failure" | "error" | "timed_out" | "startup_failure" | "action_required" | "cancelled"
            | "stale",
        ) => CheckState::Failed,
        Some("pending" | "expected") | None => CheckState::Running,
        Some(_) => CheckState::Other,
    };
    Check {
        name: text("name")
            .or_else(|| text("context"))
            .unwrap_or_else(|| "check".into()),
        state,
        url: text("detailsUrl").or_else(|| text("targetUrl")),
    }
}

pub fn pull(v: &Value) -> Option<Pull> {
    Some(Pull {
        number: v["number"].as_u64()?,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["url"].as_str()?.to_owned(),
        state: word(&v["state"])?,
        draft: v["isDraft"] == Value::Bool(true),
        conflicts: v["mergeable"] == "CONFLICTING",
        review: word(&v["reviewDecision"]).and_then(|w| serde_json::from_value(w.into()).ok()),
        auto_merge: v["autoMergeRequest"].is_object(),
        gate: gate(&v["mergeStateStatus"]),
        head: v["headRefOid"].as_str().unwrap_or_default().to_owned(),
        checks: v["statusCheckRollup"]
            .as_array()
            .into_iter()
            .flatten()
            .map(check)
            .collect(),
    })
}

/// GitHub's word for the way the repository merges by default.
pub fn merge_method(default_method: &str) -> &'static str {
    match default_method {
        "SQUASH" => "SQUASH",
        "REBASE" => "REBASE",
        _ => "MERGE",
    }
}

/// The GitHub server a pull request's address is on.
pub fn host(url: &str) -> Option<&str> {
    let host = url.strip_prefix("https://")?.split('/').next()?;
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pull_request_is_read_with_its_checks() {
        let p = pull(&json!({
            "autoMergeRequest": null, "isDraft": false, "mergeable": "CONFLICTING",
            "number": 51, "reviewDecision": "", "state": "OPEN", "headRefOid": "abc",
            "title": "T", "url": "https://github.com/o/r/pull/51",
            "statusCheckRollup": [
                { "__typename": "CheckRun", "name": "mac", "status": "COMPLETED",
                  "conclusion": "CANCELLED", "detailsUrl": "https://x/1" },
                { "__typename": "CheckRun", "name": "test", "status": "IN_PROGRESS", "conclusion": "" },
                { "__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE" },
                { "__typename": "StatusContext", "context": "deploy", "state": "SUCCESS",
                  "targetUrl": "https://x/2" },
            ],
        }))
        .unwrap();
        assert_eq!((p.number, p.state.as_str()), (51, "open"));
        assert!(p.conflicts && !p.auto_merge && p.review.is_none());
        let got: Vec<(&str, CheckState)> = p
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            got,
            [
                ("mac", CheckState::Failed),
                ("test", CheckState::Running),
                ("lint", CheckState::Failed),
                ("deploy", CheckState::Passed),
            ]
        );
        assert_eq!(p.checks[3].url.as_deref(), Some("https://x/2"));
        assert_eq!(pull(&json!({})), None);
        let review = |said: &str| {
            let v = json!({ "number": 1, "state": "OPEN", "url": "u", "reviewDecision": said });
            pull(&v).unwrap().review
        };
        assert_eq!(review("CHANGES_REQUESTED"), Some(Review::ChangesRequested));
        assert_eq!(review("SOMETHING_NEW"), None);
    }

    #[test]
    fn a_merge_goes_the_way_the_repository_does() {
        assert_eq!(merge_method("SQUASH"), "SQUASH");
        assert_eq!(merge_method("REBASE"), "REBASE");
        assert_eq!(merge_method("MERGE"), "MERGE");
        assert_eq!(host("https://github.com/o/r/pull/5"), Some("github.com"));
        assert_eq!(host("o/r"), None);
    }

    #[test]
    fn only_a_pull_request_github_holds_back_is_held() {
        // `UNSTABLE` is mergeable now, with checks running or failed.
        for (status, is) in [
            ("BLOCKED", Gate::Held),
            ("BEHIND", Gate::Held),
            ("UNSTABLE", Gate::Ready),
            ("CLEAN", Gate::Ready),
            ("HAS_HOOKS", Gate::Ready),
            ("DIRTY", Gate::Unknown),
            ("UNKNOWN", Gate::Unknown),
            ("", Gate::Unknown),
        ] {
            let v = json!({ "number": 1, "state": "OPEN", "url": "u", "mergeStateStatus": status });
            assert_eq!(pull(&v).unwrap().gate, is, "{status}");
        }
    }
}
