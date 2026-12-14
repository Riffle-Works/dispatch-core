//! `worktrees.*` settings: when worktrees are removed, whether build output
//! in idle ones is deleted, and whether the projects' own worktrees count.
//! Kept in the core's database, one row, so every surface sees the same.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// When a worktree is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Cleanup {
    /// When its run lands or closes, or its task is done or cancelled.
    #[default]
    OnLand,
    /// As `on-land`, and any finished one idle `afterDays` days.
    AfterDays,
    /// Never on its own; only "Clean up now" removes one.
    Never,
}

/// Every `worktrees.*` setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub cleanup: Cleanup,
    /// For `after-days`: how many idle days.
    pub after_days: u32,
    /// Delete `target/`, `node_modules` and `.next` (only where git ignores
    /// them) in worktrees idle over a day or whose run failed or stopped.
    pub prune_build_output: bool,
    /// Also clean the registered projects' own worktrees (`git worktree
    /// list`), not only the ones runs made.
    pub projects: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            cleanup: Cleanup::OnLand,
            after_days: 7,
            prune_build_output: true,
            projects: false,
        }
    }
}

/// A change to the settings: each one given replaces the stored one.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub cleanup: Option<Cleanup>,
    pub after_days: Option<u32>,
    pub prune_build_output: Option<bool>,
    pub projects: Option<bool>,
}

impl Settings {
    /// These settings with `change` applied; refuses a zero `afterDays`.
    pub fn with(mut self, change: &Change) -> Result<Settings, RpcError> {
        if change.after_days == Some(0) {
            return Err(RpcError::invalid_params("`afterDays` is at least 1"));
        }
        if let Some(c) = change.cleanup {
            self.cleanup = c;
        }
        if let Some(d) = change.after_days {
            self.after_days = d;
        }
        if let Some(p) = change.prune_build_output {
            self.prune_build_output = p;
        }
        if let Some(p) = change.projects {
            self.projects = p;
        }
        Ok(self)
    }
}

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "runner/0004-worktree-settings",
    sql: "CREATE TABLE worktree_settings (only INTEGER PRIMARY KEY CHECK (only = 1), json TEXT NOT NULL);",
}];

/// The stored settings, or the defaults.
pub fn read(conn: &rusqlite::Connection) -> Result<Settings, RpcError> {
    let row: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT json FROM worktree_settings WHERE only = 1",
        [],
        |r| r.get(0),
    ))?;
    Ok(row
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default())
}

pub fn write(conn: &rusqlite::Connection, s: &Settings) -> Result<(), RpcError> {
    let json = serde_json::to_string(s).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT OR REPLACE INTO worktree_settings (only, json) VALUES (1, ?1)",
        [json],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_clean_on_land_and_prune_build_output() {
        let s = Settings::default();
        assert_eq!(s.cleanup, Cleanup::OnLand);
        assert!(s.prune_build_output && !s.projects);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["cleanup"], "on-land");
    }

    #[test]
    fn a_change_replaces_only_what_it_names() {
        let c: Change = serde_json::from_value(serde_json::json!({
            "cleanup": "after-days", "afterDays": 3
        }))
        .unwrap();
        let s = Settings::default().with(&c).unwrap();
        assert_eq!((s.cleanup, s.after_days), (Cleanup::AfterDays, 3));
        assert!(s.prune_build_output);
        let zero = Change {
            after_days: Some(0),
            ..Change::default()
        };
        assert!(Settings::default().with(&zero).is_err());
    }
}
