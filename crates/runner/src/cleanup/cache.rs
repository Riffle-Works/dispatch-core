//! One cargo target folder per project, shared by its runs, so a new
//! worktree reuses what earlier runs built instead of filling a `target/`
//! of its own. Cargo locks the folder while it builds, so two runs' cargo
//! commands in one project wait for each other rather than clash.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where a project's runs share their build output: beside the runs'
/// worktree folder, under `build-cache/<project>`.
pub fn dir(runs_root: &Path, project: &str) -> PathBuf {
    runs_root
        .parent()
        .unwrap_or(runs_root)
        .join("build-cache")
        .join(project)
}

/// The environment a run in `worktree` gets for its builds:
/// `CARGO_TARGET_DIR` when the worktree is a cargo project and the core was
/// not started with one already (the person's choice wins).
pub fn env(runs_root: &Path, project: &str, worktree: &Path) -> BTreeMap<String, String> {
    let set = std::env::var_os("CARGO_TARGET_DIR").is_some();
    env_for(
        runs_root,
        project,
        worktree.join("Cargo.toml").is_file(),
        set,
    )
}

/// The deciding half of [`env`].
pub fn env_for(
    runs_root: &Path,
    project: &str,
    cargo: bool,
    already_set: bool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if cargo && !already_set {
        let target = dir(runs_root, project).join("cargo");
        out.insert(
            "CARGO_TARGET_DIR".to_owned(),
            target.to_string_lossy().into_owned(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cargo_project_shares_one_target_per_project() {
        let root = Path::new("/h/default/worktrees");
        let env = env_for(root, "p-1", true, false);
        assert_eq!(env["CARGO_TARGET_DIR"], "/h/default/build-cache/p-1/cargo");
        assert!(env_for(root, "p-1", false, false).is_empty());
        assert!(env_for(root, "p-1", true, true).is_empty());
    }
}
