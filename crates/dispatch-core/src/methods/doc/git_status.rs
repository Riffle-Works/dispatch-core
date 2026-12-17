//! What git says of a docs folder's files: changed, not committed.
//!
//! The repo is the person's, and an agent may have written its config: git
//! runs here with no fsmonitor command, no hooks, no optional locks, and
//! none of the caller's `GIT_*` variables, so reading a status runs nothing
//! the repo or the environment names.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use super::source::Folder;
use super::types::DocSummary;

/// `git` in `repo`, safe to run against a repo the core does not trust.
pub fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "--no-optional-locks",
    ])
    .arg("-C")
    .arg(repo);
    cmd
}

/// The paths under the folder git sees changed or new: relative to the
/// folder. None when git could not say (not a repo, no git).
pub fn uncommitted(folder: &Folder) -> Option<BTreeSet<String>> {
    let out = git(&folder.repo)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
        ])
        .arg(&folder.root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let prefix = format!("{}/", folder.stored.folder.trim_end_matches('/'));
    Some(
        changed_paths(&String::from_utf8_lossy(&out.stdout))
            .into_iter()
            .filter_map(|p| p.strip_prefix(&prefix).map(str::to_owned))
            .collect(),
    )
}

/// The paths `git status --porcelain=v1 -z` names, a rename by its new
/// path.
pub fn changed_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let Some(path) = record.get(3..) else {
            continue;
        };
        out.push(path.to_owned());
        if matches!(record.as_bytes().first(), Some(b'R' | b'C')) {
            records.next();
        }
    }
    out
}

/// Fill in what git says of each summary's file.
pub fn mark(folder: &Folder, summaries: &mut [DocSummary]) {
    let changed = uncommitted(folder);
    for s in summaries {
        if let Some(f) = &mut s.file {
            f.uncommitted = changed.as_ref().map(|c| c.contains(&f.path));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    /// `git` as anyone would run it, with the repo's own config.
    fn plain(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn a_configured_fsmonitor_command_does_not_run() {
        let repo = tempfile::tempdir().unwrap();
        let marker = repo.path().join("fsmonitor-ran");
        let hook = repo.path().join("fsmonitor.sh");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .unwrap();
        crate::platform::make_executable(&hook).unwrap();
        plain(repo.path(), &["init", "-q"]);
        plain(
            repo.path(),
            &["config", "core.fsmonitor", hook.to_str().unwrap()],
        );
        std::fs::write(repo.path().join("a.md"), "# A\n").unwrap();

        // As configured, git runs the repo's command on a status...
        plain(repo.path(), &["status", "--porcelain"]);
        assert!(marker.exists(), "the control run should run the hook");
        std::fs::remove_file(&marker).unwrap();

        // ...but not when the core asks.
        let out = super::git(repo.path())
            .args(["status", "--porcelain=v1", "-z"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("a.md"));
        assert!(!marker.exists(), "the repo's fsmonitor command ran");
    }
}
