//! What the runner reads from a project's `.dispatch/config.yml`: verify
//! steps, the fix loop's cap, the autonomy rung, agent programs and the
//! worktree budget. People write and review that file, so it is read, never
//! written, and a missing key takes today's default.

use std::collections::BTreeMap;
use std::path::Path;

use home::model::StatusModel;
use kernel::rpc::RpcError;
use serde::Deserialize;
use serde_json::Value;

/// One verify step: a name and a shell command run in the worktree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VerifyStep {
    pub name: String,
    pub command: String,
}

/// The runner's settings for one project.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub verify_steps: Vec<VerifyStep>,
    /// Fix rounds before the task goes to a person.
    pub fix_cap: u32,
    /// The autonomy rung, 1 to 4 (`docs/design/autonomy-ladder.md`).
    pub rung: u8,
    /// Agent programs by agent name, replacing `claude`, `codex` or a
    /// preset's binary.
    pub programs: BTreeMap<String, String>,
    pub worktree_budget: u64,
    pub statuses: StatusModel,
}

/// The fix loop's default cap: today's `DEFAULT_FIX_LOOP.cap`.
pub const DEFAULT_FIX_CAP: u32 = 5;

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
        let fix_cap = raw
            .pointer("/fixLoop/cap")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_FIX_CAP, |c| u32::try_from(c.min(50)).unwrap_or(50));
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
        Ok(RunnerConfig {
            verify_steps,
            fix_cap,
            rung,
            programs,
            worktree_budget,
            statuses,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let none = RunnerConfig::from_value(&Value::Null).unwrap();
        assert_eq!((none.fix_cap, none.rung), (DEFAULT_FIX_CAP, 1));
        let raw = serde_json::json!({
            "verifySteps": [{ "name": "test", "command": "true" }],
            "fixLoop": { "cap": 2 },
            "policy": { "rung": 9 },
            "runner": { "agents": { "claude": { "program": "/bin/fake" } } },
        });
        let c = RunnerConfig::from_value(&raw).unwrap();
        assert_eq!(c.verify_steps.len(), 1);
        assert_eq!((c.fix_cap, c.rung), (2, 4));
        assert_eq!(c.programs["claude"], "/bin/fake");
    }
}
