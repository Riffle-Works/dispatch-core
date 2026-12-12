//! Sharing compiled Rust between runs. A run's cargo builds go through
//! `sccache` when it is installed, which caches each compile by its inputs'
//! contents, so a new worktree reuses what earlier runs compiled.
//!
//! A shared `CARGO_TARGET_DIR` is not used: cargo names a crate's artifacts
//! by its name and version, not its folder, so two worktrees of one
//! workspace overwrite each other's and one can run the other's code.

use std::collections::BTreeMap;
use std::path::Path;

/// The environment a run in `worktree` gets for its builds:
/// `RUSTC_WRAPPER=sccache` when the worktree is a cargo project, sccache is
/// on the core's PATH, and the core was not started with a wrapper already
/// (the person's choice wins).
pub fn env(worktree: &Path) -> BTreeMap<String, String> {
    let set = std::env::var_os("RUSTC_WRAPPER").is_some();
    env_for(
        worktree.join("Cargo.toml").is_file(),
        sccache_installed(),
        set,
    )
}

fn sccache_installed() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("sccache").is_file()))
}

/// The deciding half of [`env`].
pub fn env_for(cargo: bool, sccache: bool, already_set: bool) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if cargo && sccache && !already_set {
        out.insert("RUSTC_WRAPPER".to_owned(), "sccache".to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cargo_project_compiles_through_sccache_only_when_it_is_there() {
        assert_eq!(env_for(true, true, false)["RUSTC_WRAPPER"], "sccache");
        assert!(env_for(true, false, false).is_empty(), "not installed");
        assert!(env_for(false, true, false).is_empty(), "not cargo");
        assert!(
            env_for(true, true, true).is_empty(),
            "the person's wrapper wins"
        );
    }
}
