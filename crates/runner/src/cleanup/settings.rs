//! `worktrees.*` settings: where runs put their worktrees, when worktrees
//! are removed, whether build output in idle ones is deleted, and whether
//! the projects' own worktrees count.
//! Kept in the core's database, one row, so every surface sees the same.

use std::path::{Path, PathBuf};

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
    /// The folder new runs' worktrees go in, absolute; none is the core's
    /// own `worktrees` folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            cleanup: Cleanup::OnLand,
            after_days: 7,
            prune_build_output: true,
            projects: false,
            folder: None,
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
    /// An absolute folder (`~/` allowed); empty goes back to the default.
    pub folder: Option<String>,
}

/// The settings as shown, with the folder runs use when none is set.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    #[serde(flatten)]
    pub settings: Settings,
    pub default_folder: String,
}

/// `raw` as an absolute folder: `~/` is the home folder; refuses a relative
/// path or a file.
pub fn folder(raw: &str, home: Option<&Path>) -> Result<PathBuf, RpcError> {
    let raw = raw.trim();
    let path = match (raw.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest),
        (_, Some(h)) if raw == "~" => h.to_path_buf(),
        _ => PathBuf::from(raw),
    };
    if !path.is_absolute() {
        return Err(RpcError::invalid_params(format!(
            "`folder` must be absolute, not `{raw}`"
        )));
    }
    if path.exists() && !path.is_dir() {
        return Err(RpcError::invalid_params(format!(
            "`{}` is a file, not a folder",
            path.display()
        )));
    }
    Ok(path)
}

/// Where new runs' worktrees go: the set folder, or `default`.
pub fn run_root(s: &Settings, default: &Path) -> PathBuf {
    s.folder
        .as_deref()
        .map_or_else(|| default.to_path_buf(), PathBuf::from)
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
        if let Some(f) = &change.folder {
            self.folder = if f.trim().is_empty() {
                None
            } else {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                Some(folder(f, home.as_deref())?.to_string_lossy().into_owned())
            };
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

    #[test]
    fn a_folder_is_absolute_with_home_expanded_and_empty_resets_it() {
        // An absolute home on this system: `/Users/me` has no drive on
        // Windows.
        let home = std::env::temp_dir().join("me");
        let home = home.as_path();
        assert_eq!(folder("~/wt", Some(home)).unwrap(), home.join("wt"));
        let wt = std::env::temp_dir().join("x").join("wt");
        let text = wt.display().to_string();
        assert_eq!(folder(&format!(" {text} "), None).unwrap(), wt);
        assert!(folder("wt", Some(home)).is_err());
        let set = Settings::default()
            .with(&Change {
                folder: Some(text),
                ..Change::default()
            })
            .unwrap();
        assert_eq!(run_root(&set, Path::new("/d")), wt);
        let reset = set
            .with(&Change {
                folder: Some(String::new()),
                ..Change::default()
            })
            .unwrap();
        assert_eq!(reset.folder, None);
        assert_eq!(run_root(&reset, Path::new("/d")), PathBuf::from("/d"));
    }

    #[test]
    fn settings_stored_before_the_folder_read_as_the_default_folder() {
        let old = r#"{"cleanup":"never","afterDays":3,"pruneBuildOutput":false,"projects":true}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.cleanup, s.folder), (Cleanup::Never, None));
    }
}
