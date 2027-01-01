//! What the runner reads from a project's `.dispatch/config.yml`: the
//! checks (`verifySteps`), when a review runs and what it checks (`review`,
//! `review.criteria`, `review.gate`) and the security pass
//! (`review.security`), how runs land
//! (`landing`, `milestone.prs`), the autonomy rung, agent programs and the
//! worktree budget. People write and review that file, so it is read, never
//! written, and a missing key takes its default. `fixLoop` is no longer
//! read: nothing loops on its own.

use std::collections::BTreeMap;
use std::path::Path;

use home::model::StatusModel;
use kernel::rpc::RpcError;
use serde::Deserialize;
use serde_json::Value;

pub use crate::security::SecurityConfig;

/// One verify step: a name and a shell command run in the worktree.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyStep {
    pub name: String,
    pub command: String,
    /// How many minutes of calm machine time it may run
    /// (`timeoutMinutes`); unset, [`crate::verify_clock::DEFAULT_LIMIT`].
    #[serde(default)]
    pub timeout_minutes: Option<f64>,
}

/// When a reviewer agent reads a run's diff before its pull request opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewWhen {
    /// Only when a person asks (`run.review`). The default.
    Asked,
    /// Every run, once.
    Always,
    /// Runs whose diff touches `review.paths`, once.
    Risky,
}

/// Where a milestone's tasks' pull requests go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MilestonePrs {
    /// Into the milestone's branch, and the milestone gets one pull request
    /// into the default branch once its tasks are in. The default.
    Branch,
    /// Each straight into the default branch.
    Main,
}

/// The runner's settings for one project.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// The checks: the only step that runs on its own after the agent.
    pub verify_steps: Vec<VerifyStep>,
    pub review: ReviewWhen,
    /// For `review: risky`: the paths (globs) whose change asks for one.
    pub review_paths: Vec<String>,
    /// The security pass on every run (`review.security`): on by default.
    pub security: SecurityConfig,
    /// The project's own review criteria (`review.criteria`).
    pub review_criteria: Vec<crate::review_config::Criterion>,
    /// Whether a critical finding stops the run (`review.gate`).
    pub review_gate: crate::review_config::Gate,
    pub milestone_prs: MilestonePrs,
    /// With no GitHub connection, let `run.merge` merge a run into its base
    /// here (`landing.local`). Off by default.
    pub land_local: bool,
    /// The git remote run branches are pushed to (`landing.remote`).
    pub remote: String,
    /// How often an open pull request is looked at (`landing.pollSeconds`).
    pub poll_ms: u64,
    /// The autonomy rung, 1 to 4 (`docs/design/autonomy-ladder.md`).
    pub rung: u8,
    /// Agent programs by agent name, replacing `claude`, `codex` or a
    /// preset's binary.
    pub programs: BTreeMap<String, String>,
    pub worktree_budget: u64,
    pub statuses: StatusModel,
    /// The preview the browser steps run against (`preview`), if any.
    pub preview: Option<crate::preview::PreviewConfig>,
}

/// How often open pull requests are looked at by default, in seconds.
pub const DEFAULT_POLL_SECONDS: u64 = 30;

/// `review`: `true`, `false` or `risky`, or `{when, paths}`.
fn review(raw: &Value) -> Result<(ReviewWhen, Vec<String>), String> {
    let word = |v: &Value| match v {
        Value::Null | Value::Bool(false) => Ok(ReviewWhen::Asked),
        Value::Bool(true) => Ok(ReviewWhen::Always),
        Value::String(w) => match w.as_str() {
            "false" | "asked" => Ok(ReviewWhen::Asked),
            "true" | "always" => Ok(ReviewWhen::Always),
            "risky" => Ok(ReviewWhen::Risky),
            other => Err(format!("`review` is true, false or risky, not `{other}`")),
        },
        _ => Err("`review` is true, false or risky".to_owned()),
    };
    match raw.get("review") {
        Some(Value::Object(o)) => {
            let paths: Vec<String> = match o.get("paths") {
                Some(p) => {
                    serde_json::from_value(p.clone()).map_err(|e| format!("`review.paths`: {e}"))?
                }
                None => Vec::new(),
            };
            let when = match o.get("when") {
                Some(w) => word(w)?,
                None if !paths.is_empty() => ReviewWhen::Risky,
                // Criteria and a gate mean nothing with no review to run
                // them, so they ask for one.
                None if o.get("criteria").is_some_and(|c| !c.is_null())
                    || o.get("gate").is_some_and(|g| !g.is_null()) =>
                {
                    ReviewWhen::Always
                }
                None => ReviewWhen::Asked,
            };
            Ok((when, paths))
        }
        Some(v) => Ok((word(v)?, Vec::new())),
        None => Ok((ReviewWhen::Asked, Vec::new())),
    }
}

impl RunnerConfig {
    /// Read `<project>/.dispatch/config.yml`; defaults when there is none.
    pub fn read(project: &Path) -> Result<RunnerConfig, RpcError> {
        let file = project.join(".dispatch").join("config.yml");
        let raw: Value = match std::fs::read_to_string(&file) {
            Ok(text) => serde_norway::from_str(&text)
                .map_err(|e| RpcError::invalid_params(format!("{}: {e}", file.display())))?,
            Err(_) => Value::Null,
        };
        Self::from_value(&raw)
            .map_err(|e| RpcError::invalid_params(format!("{}: {e}", file.display())))
    }

    /// The settings a parsed config file implies.
    pub fn from_value(raw: &Value) -> Result<RunnerConfig, String> {
        let verify_steps = match raw.get("verifySteps") {
            Some(v) if !v.is_null() => {
                serde_json::from_value(v.clone()).map_err(|e| format!("`verifySteps`: {e}"))?
            }
            _ => Vec::new(),
        };
        if let Some(bad) = verify_steps.iter().find(|s: &&VerifyStep| {
            s.timeout_minutes
                .is_some_and(|m| !(m.is_finite() && m > 0.0))
        }) {
            return Err(format!(
                "`verifySteps`: `timeoutMinutes` of `{}` is a number of minutes over 0",
                bad.name
            ));
        }
        let (review, review_paths) = review(raw)?;
        let security = SecurityConfig::from_value(raw.pointer("/review/security"))?;
        let (review_criteria, review_gate) = crate::review_config::read(raw)?;
        let milestone_prs = match raw.pointer("/milestone/prs").and_then(Value::as_str) {
            None | Some("branch") => MilestonePrs::Branch,
            Some("main") => MilestonePrs::Main,
            Some(other) => {
                return Err(format!("`milestone.prs` is branch or main, not `{other}`"));
            }
        };
        let land_local = raw
            .pointer("/landing/local")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let remote = raw
            .pointer("/landing/remote")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty() && !r.starts_with('-'))
            .unwrap_or("origin")
            .to_owned();
        let poll_ms = raw
            .pointer("/landing/pollSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_POLL_SECONDS)
            .clamp(1, 3600)
            * 1000;
        let rung = raw
            .pointer("/policy/rung")
            .and_then(Value::as_u64)
            .map_or(1, |r| u8::try_from(r.clamp(1, 4)).unwrap_or(1));
        let programs = raw
            .pointer("/runner/agents")
            .and_then(Value::as_object)
            .map(|agents| {
                agents
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.get("program")?.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let worktree_budget = raw
            .pointer("/runner/worktreeBudget")
            .and_then(Value::as_u64)
            .unwrap_or(crate::worktree::DEFAULT_BUDGET);
        let statuses = StatusModel::from_config(raw)?;
        let preview = crate::preview::from_config(raw)?;
        Ok(RunnerConfig {
            verify_steps,
            review,
            review_paths,
            security,
            review_criteria,
            review_gate,
            milestone_prs,
            land_local,
            remote,
            poll_ms,
            rung,
            programs,
            worktree_budget,
            statuses,
            preview,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let none = RunnerConfig::from_value(&Value::Null).unwrap();
        assert_eq!((none.review, none.rung), (ReviewWhen::Asked, 1));
        assert_eq!(none.milestone_prs, MilestonePrs::Branch);
        assert!(!none.land_local);
        assert_eq!((none.remote.as_str(), none.poll_ms), ("origin", 30_000));
        let raw = serde_json::json!({
            "verifySteps": [{ "name": "test", "command": "true" }],
            "fixLoop": { "cap": 2 },
            "policy": { "rung": 9 },
            "runner": { "agents": { "claude": { "program": "/bin/fake" } } },
            "review": { "paths": ["src/auth/**"] },
            "milestone": { "prs": "main" },
            "landing": { "local": true, "remote": "upstream", "pollSeconds": 0 },
        });
        let c = RunnerConfig::from_value(&raw).unwrap();
        assert_eq!(c.verify_steps.len(), 1);
        assert_eq!(c.rung, 4);
        assert_eq!(c.programs["claude"], "/bin/fake");
        assert_eq!(
            (c.review, c.review_paths.as_slice()),
            (ReviewWhen::Risky, &["src/auth/**".to_owned()][..])
        );
        assert_eq!(c.milestone_prs, MilestonePrs::Main);
        assert!(c.land_local);
        assert_eq!((c.remote.as_str(), c.poll_ms), ("upstream", 1000));
        for (v, want) in [
            (serde_json::json!(true), ReviewWhen::Always),
            (serde_json::json!("risky"), ReviewWhen::Risky),
            (serde_json::json!(false), ReviewWhen::Asked),
        ] {
            let c = RunnerConfig::from_value(&serde_json::json!({ "review": v })).unwrap();
            assert_eq!(c.review, want);
        }
        assert!(RunnerConfig::from_value(&serde_json::json!({ "review": "sometimes" })).is_err());
        assert!(
            RunnerConfig::from_value(&serde_json::json!({ "milestone": { "prs": "x" } })).is_err()
        );
    }

    #[test]
    fn a_verify_step_sets_its_own_timeout_in_minutes() {
        let raw = serde_json::json!({ "verifySteps": [
            { "name": "check", "command": "just check", "timeoutMinutes": 45 },
            { "name": "quick", "command": "true" },
        ] });
        let c = RunnerConfig::from_value(&raw).unwrap();
        assert_eq!(c.verify_steps[0].timeout_minutes, Some(45.0));
        assert_eq!(c.verify_steps[1].timeout_minutes, None);
        for bad in [0, -5] {
            let raw = serde_json::json!({ "verifySteps": [
                { "name": "check", "command": "true", "timeoutMinutes": bad },
            ] });
            let err = RunnerConfig::from_value(&raw).unwrap_err();
            assert!(err.contains("timeoutMinutes"), "{err}");
        }
    }
}

/// A `.dispatch/config.yml` to start from: one check, and landing here.
pub const STARTER: &str = "\
verifySteps:
  - name: test
    command: make test   # your project's checks
landing:
  local: true          # merge here with `run merge`; drop it to land by pull request
";

/// What to tell someone whose project has no `.dispatch/config.yml`: no
/// checks run and nothing is set up to land. `None` when the file is there.
pub fn missing_notice(project: &Path) -> Option<String> {
    let file = project.join(".dispatch").join("config.yml");
    if file.exists() {
        return None;
    }
    Some(format!(
        "No {} yet: runs here have no checks (`verifySteps`) and land only through a \
         GitHub pull request (`landing`). To set them, start from:\n\n{STARTER}",
        file.display()
    ))
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn a_project_without_a_config_is_told_how_to_add_one() {
        let dir = tempfile::tempdir().unwrap();
        let notice = missing_notice(dir.path()).unwrap();
        assert!(notice.contains("no checks"), "{notice}");
        assert!(notice.contains("verifySteps:"), "{notice}");
        std::fs::create_dir(dir.path().join(".dispatch")).unwrap();
        std::fs::write(dir.path().join(".dispatch/config.yml"), STARTER).unwrap();
        assert_eq!(missing_notice(dir.path()), None);
    }

    #[test]
    fn the_starter_is_a_config_the_runner_reads() {
        let raw: Value = serde_norway::from_str(STARTER).unwrap();
        let config = RunnerConfig::from_value(&raw).unwrap();
        assert_eq!(config.verify_steps.len(), 1);
        assert!(config.land_local);
    }
}
