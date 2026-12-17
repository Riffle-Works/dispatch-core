//! Which of a docs folder's files are changed, not committed.
//!
//! The repo is the person's, and an agent may have written its config. So
//! the core never asks `git status`, which runs the repo's clean filters and
//! fsmonitor command. It compares instead: the blob ids `git ls-tree` names
//! at `HEAD`, and the ids `git hash-object --no-filters` gives the files on
//! disk. A file whose ids differ, or that one side lacks, is not committed.
//! Neither command runs anything the repo's config names, and git runs with
//! no fsmonitor, no hooks, no optional locks and none of the caller's
//! `GIT_*` variables besides.

use std::collections::{BTreeMap, BTreeSet};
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

/// The folder as the repo names it: `docs`, with `/`.
fn in_repo(folder: &Folder) -> Option<String> {
    let rel = folder.root.strip_prefix(&folder.repo).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_str().map(str::to_owned))
        .collect::<Option<_>>()?;
    Some(parts.join("/"))
}

/// The blob each file under `prefix` has at `HEAD`, by its path relative to
/// the folder, from `git ls-tree -r -z` output.
pub fn parse_tree(text: &str, prefix: &str) -> BTreeMap<String, String> {
    let lead = format!("{}/", prefix.trim_end_matches('/'));
    text.split('\0')
        .filter_map(|record| {
            let (meta, path) = record.split_once('\t')?;
            let mut words = meta.split(' ');
            let (_mode, kind, id) = (words.next()?, words.next()?, words.next()?);
            let rel = path.strip_prefix(&lead)?;
            (kind == "blob").then(|| (rel.to_owned(), id.to_owned()))
        })
        .collect()
}

/// Which of `paths` are not committed: the id on disk differs from the id
/// at `HEAD`, or one of them is missing. A path neither has is nothing to
/// commit.
pub fn differing(
    at_head: &BTreeMap<String, String>,
    on_disk: &BTreeMap<String, String>,
    paths: &[&str],
) -> BTreeSet<String> {
    paths
        .iter()
        .filter(|p| at_head.get(**p) != on_disk.get(**p))
        .map(|p| (*p).to_owned())
        .collect()
}

/// The blobs at `HEAD` under the folder. Empty in a repo with no commit
/// yet; None outside a repo, or when git could not say.
fn at_head(folder: &Folder, prefix: &str) -> Option<BTreeMap<String, String>> {
    let out = git(&folder.repo)
        .args(["ls-tree", "-r", "-z", "--full-tree", "HEAD", "--", prefix])
        .output()
        .ok()?;
    if out.status.success() {
        return Some(parse_tree(&String::from_utf8_lossy(&out.stdout), prefix));
    }
    let repo = git(&folder.repo)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .ok()?;
    repo.status.success().then(BTreeMap::new)
}

/// The blob id each of `paths` would have, read as it is on disk with no
/// filter. Paths that are not regular files are left out.
fn on_disk(folder: &Folder, paths: &[&str]) -> Option<BTreeMap<String, String>> {
    let here: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|p| std::fs::symlink_metadata(folder.root.join(p)).is_ok_and(|m| m.is_file()))
        .collect();
    if here.is_empty() {
        return Some(BTreeMap::new());
    }
    let out = git(&folder.repo)
        .args(["hash-object", "--no-filters", "--"])
        .args(here.iter().map(|p| folder.root.join(p)))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let ids: Vec<&str> = text.lines().collect();
    (ids.len() == here.len()).then(|| {
        here.iter()
            .zip(ids)
            .map(|(p, id)| ((*p).to_owned(), id.to_owned()))
            .collect()
    })
}

/// Which of `paths` (relative to the folder) are changed, not committed.
/// None when git could not say.
pub fn not_committed(folder: &Folder, paths: &[&str]) -> Option<BTreeSet<String>> {
    let prefix = in_repo(folder)?;
    let head = at_head(folder, &prefix)?;
    let disk = on_disk(folder, paths)?;
    Some(differing(&head, &disk, paths))
}

/// Fill in what git says of each summary's file.
pub fn mark(folder: &Folder, summaries: &mut [DocSummary]) {
    let paths: Vec<String> = summaries
        .iter()
        .filter_map(|s| s.file.as_ref().map(|f| f.path.clone()))
        .collect();
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let changed = not_committed(folder, &refs);
    for s in summaries {
        if let Some(f) = &mut s.file {
            f.uncommitted = changed.as_ref().map(|c| c.contains(&f.path));
        }
    }
}

#[cfg(test)]
#[path = "git_status_tests.rs"]
mod tests;
