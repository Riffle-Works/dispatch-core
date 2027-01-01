//! Review: a separate agent reads the diff and reports findings, and the
//! runner adds its own checks. It runs only when a person asks or the
//! project wants one (`review`), and its verdict goes in the pull request's
//! description. It blocks only under `review.gate: critical`, where a
//! critical finding stops the run for the Overseer (`gated`). Ported from
//! today's `orchestrator/review.ts`: the output format and its parser and the destructive-write markers, with
//! today's fixtures as the tests. Writing outside the task's declared files
//! is never a finding: declared files are advisory, and what a run wrote is
//! recorded onto its task instead (`scope`).
//!
//! What the reviewer is given beyond the diff (linked docs, past decisions,
//! overlapping work, the project's criteria) is in `review_context`, and
//! the prompt itself in `review_prompt`. A finding names its `source`: the
//! spec section, decision, overlapping work or criterion it comes from.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Run;
use crate::review_config::{Criterion, Gate};
use crate::text::inline;

const SEVERITIES: &[&str] = &["critical", "important", "minor"];
const RECOMMENDATIONS: &[&str] = &["blocks", "park"];
/// Files bigger than this are not scanned for destructive markers.
const MAX_SCAN_BYTES: u64 = 512_000;

/// One finding, from the reviewer or the runner's own checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub file: Option<String>,
    pub line: Option<u64>,
    /// `blocks` (must not merge until fixed) or `park` (a person may ship
    /// without it).
    pub recommendation: Option<String>,
    /// Files the finding covers, for the runner's batched checks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// `none` for the runner's own checks, else who raised it.
    pub raised_by: String,
    /// What the finding comes from: `spec:<doc>#<section>`,
    /// `decision:<doc or #memory>`, `overlap:<task or run>`,
    /// `criterion:<name>` or `diff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The words of that source it rests on, quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

impl Finding {
    /// Whether it stops the merge: a critical finding, or one that says so.
    pub fn blocks(&self) -> bool {
        self.severity == "critical" || self.recommendation.as_deref() == Some("blocks")
    }
}

static DESTRUCTIVE: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    const ARG: &str = r#"['"`]"#;
    let sub = |name: &str| format!(r"(?:git\s+{name}\b|{ARG}{name}{ARG})");
    let markers = [
        ("git checkout", sub("checkout")),
        ("git reset --hard", r"--hard(?:[^\w-]|$)".to_owned()),
        (
            "git clean -fd",
            format!(r"{}[^\n]*-[a-z]*[fd]", sub("clean")),
        ),
        (
            "branch deletion",
            format!(r"{}[^\n]*{ARG}?(?:-D|--delete)\b", sub("branch")),
        ),
        (
            "worktree removal",
            format!(r"{}[^\n]*{ARG}?(?:remove|prune)\b", sub("worktree")),
        ),
        (
            "recursive delete",
            r"\brmSync\(|\brmdirSync\(|\bunlinkSync\(|rm -rf".to_owned(),
        ),
        ("forced overwrite", r"force:\s*true".to_owned()),
        ("bulk data delete", "DROP TABLE|TRUNCATE TABLE".to_owned()),
    ];
    markers
        .into_iter()
        .map(|(label, pattern)| (label, Regex::new(&pattern).expect("a marker compiles")))
        .collect()
});

/// The first destructive marker in `text`.
pub fn destructive_marker(text: &str) -> Option<&'static str> {
    DESTRUCTIVE
        .iter()
        .find(|(_, re)| re.is_match(text))
        .map(|(label, _)| *label)
}

/// Changed files under `root` that hold a destructive marker, as findings.
pub fn scan_destructive(root: &Path, files: &[String]) -> Vec<Finding> {
    files
        .iter()
        .filter_map(|rel| {
            let path = root.join(rel);
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > MAX_SCAN_BYTES {
                return None;
            }
            let text = std::fs::read_to_string(&path).ok()?;
            let marker = destructive_marker(&text)?;
            Some(Finding {
                severity: "important".into(),
                title: format!("destructive operation in a changed file ({marker})"),
                detail: format!(
                    "{rel} can destroy state the diff does not show ({marker}). Confirm it is \
                     reachable only when intended."
                ),
                file: Some(rel.clone()),
                line: None,
                recommendation: None,
                files: Vec::new(),
                raised_by: "none".into(),
                source: Some("diff".into()),
                quote: Some(marker.to_owned()),
            })
        })
        .collect()
}

static FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"```(?:json)?\s*\n([\s\S]*?)```").expect("compiles"));

/// The findings object in whatever the reviewer wrote: the whole text, the
/// last fenced block, or the outermost braces.
pub(crate) fn extract_object(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return Some(trimmed);
    }
    if let Some(last) = FENCE.captures_iter(trimmed).last() {
        return last.get(1).map(|m| m.as_str().trim());
    }
    let open = trimmed.find('{')?;
    let close = trimmed.rfind('}')?;
    (close > open).then(|| &trimmed[open..=close])
}

fn one(raw: &Value, i: usize, by: &str) -> Result<Finding, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| format!("findings[{i}] is not an object"))?;
    let text = |k: &str| obj.get(k).and_then(Value::as_str).map(str::trim);
    let severity = text("severity")
        .filter(|s| SEVERITIES.contains(s))
        .ok_or_else(|| {
            format!(
                "findings[{i}].severity must be one of {}",
                SEVERITIES.join("|")
            )
        })?;
    let title = text("title")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("findings[{i}].title must be a string"))?;
    let detail = text("detail")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("findings[{i}].detail must be a string"))?;
    let recommendation = match obj.get("recommendation") {
        None | Some(Value::Null) => None,
        Some(Value::String(r)) if RECOMMENDATIONS.contains(&r.as_str()) => Some(r.clone()),
        Some(_) => {
            return Err(format!(
                "findings[{i}].recommendation must be {}",
                RECOMMENDATIONS.join("|")
            ));
        }
    };
    Ok(Finding {
        severity: severity.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
        file: text("file").filter(|f| !f.is_empty()).map(str::to_owned),
        line: obj.get("line").and_then(Value::as_u64),
        recommendation,
        files: Vec::new(),
        raised_by: by.to_owned(),
        source: text("source").filter(|s| !s.is_empty()).map(str::to_owned),
        quote: text("quote").filter(|s| !s.is_empty()).map(str::to_owned),
    })
}

/// A finding that cites one of the project's criteria takes that
/// criterion's severity: the project, not the reviewer, decides how bad a
/// miss is. A name the project does not have is no source, so it is dropped.
pub fn apply_criteria(findings: &mut [Finding], criteria: &[Criterion]) {
    for f in findings {
        let Some(name) = f
            .source
            .as_deref()
            .and_then(|s| s.strip_prefix("criterion:"))
        else {
            continue;
        };
        match criteria.iter().find(|c| c.name == name.trim()) {
            Some(c) => f.severity.clone_from(&c.severity),
            None => f.source = None,
        }
    }
}

/// Why a review stops its run under `gate`: its critical findings, as one
/// line each; `None` when it goes on.
pub fn gated(gate: Gate, findings: &[Finding]) -> Option<String> {
    if gate == Gate::Off {
        return None;
    }
    let critical: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == "critical")
        .map(|f| {
            let from = f
                .source
                .as_deref()
                .map(|s| format!(" [{}]", inline(s)))
                .unwrap_or_default();
            format!("- {}{from}: {}", inline(&f.title), inline(&f.detail))
        })
        .collect();
    (!critical.is_empty()).then(|| {
        format!(
            "{GATE_REASON} ({} critical finding(s)):\n{}",
            critical.len(),
            critical.join("\n")
        )
    })
}

/// Whether the gate keeps commit `head` of `run` from merging: it stopped
/// on that very commit, and is still set.
pub fn holds(gate: Gate, run: &Run, head: &str) -> bool {
    gate == Gate::Critical && run.gated_heads.iter().any(|h| h == head)
}

/// Keep the held commits after a review of `head`: one the gate stopped on
/// is added, and one that was `read` and not stopped is let go. A review
/// that could not be read says nothing, so what was held stays held.
pub fn hold(commits: &mut Vec<String>, head: &str, gated: bool, read: bool) {
    if gated || read {
        commits.retain(|h| h != head);
    }
    if gated {
        commits.push(head.to_owned());
    }
}

/// How the reason of a run stopped by the review gate begins.
pub const GATE_REASON: &str = "the review gate stopped it";

/// Parse a reviewer's output. One bad entry fails the whole payload: a
/// partial read would look cleaner than it is.
pub fn parse_output(raw: &str, by: &str) -> Result<Vec<Finding>, String> {
    let json = extract_object(raw).ok_or("no JSON object in output")?;
    let parsed: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let findings = parsed
        .get("findings")
        .and_then(Value::as_array)
        .ok_or("`findings` must be an array")?;
    findings
        .iter()
        .enumerate()
        .map(|(i, f)| one(f, i, by))
        .collect()
}

pub use crate::review_prompt::{ReviewInput, prompt};
