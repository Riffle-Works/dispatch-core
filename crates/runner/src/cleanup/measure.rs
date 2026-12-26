//! Measuring worktrees for `worktrees.usage`: sizes and idle time only.
//!
//! The cleaner decides what to delete from `scan::look`, which also asks
//! git where a worktree's commits are. That is most of its work, and usage
//! never shows it, so usage has this narrower path of its own.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::scan::{BUILD_DIRS, Found, MAX_SOURCE_ENTRIES, git_newest, ignored, size};

/// What `worktrees.usage` says about one worktree.
#[derive(Debug, PartialEq, Eq)]
pub struct Measured {
    /// Everything in it, as [`size`] counts it.
    pub bytes: u64,
    /// Of that, the build folders git ignores.
    pub build_bytes: u64,
    /// Since the last change seen to it, in milliseconds.
    pub idle_ms: i64,
}

/// Measure one worktree, reading each file once: the sizes and idle time
/// [`look`] and [`size`] give, without asking git whether its work is
/// merged, pushed or committed. Nothing may be deleted on its answer.
pub fn measure(f: &Found, now: SystemTime) -> Measured {
    let dir = f.path.as_path();
    let (source_newest, candidates, bytes) = walk_sized(dir, MAX_SOURCE_ENTRIES);
    let idle_ms = source_newest
        .max(git_newest(dir))
        .and_then(|t| now.duration_since(t).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let (paths, sizes): (Vec<_>, Vec<_>) = candidates.into_iter().unzip();
    let kept = ignored(dir, paths.clone());
    let build_bytes = paths
        .iter()
        .zip(sizes)
        .filter(|(p, _)| kept.contains(p))
        .map(|(_, bytes)| bytes)
        .sum();
    Measured {
        bytes,
        build_bytes,
        idle_ms,
    }
}

/// `walk` and [`size`] in one pass: the newest time `walk` finds, its
/// build folders each with its size, and the size of everything. Past
/// `max` source entries it only adds up sizes, as `walk` stops there.
fn walk_sized(dir: &Path, max: usize) -> (Option<SystemTime>, Vec<(PathBuf, u64)>, u64) {
    let mut newest = std::fs::symlink_metadata(dir)
        .and_then(|m| m.modified())
        .ok();
    let mut builds = Vec::new();
    let mut bytes = 0;
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            let path = entry.path();
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            bytes += meta.len();
            let name = entry.file_name();
            if meta.is_dir() && (seen > max || name == ".git") {
                bytes += size(&path);
                continue;
            }
            if meta.is_dir() && BUILD_DIRS.iter().any(|b| name == *b) {
                let inside = size(&path);
                bytes += inside;
                builds.push((path, inside));
                continue;
            }
            if seen <= max
                && let Ok(t) = meta.modified()
            {
                newest = newest.max(Some(t));
            }
            if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    (newest, builds, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_the_most_entries_only_sizes_are_added_up() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for d in ["a/target", "b/target", "c/.git"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            std::fs::write(dir.join(d).join("x"), [0; 100]).unwrap();
        }
        for max in 0..8 {
            let (_, builds, bytes) = walk_sized(dir, max);
            assert_eq!(bytes, size(dir), "at most {max}");
            assert!(builds.len() <= max);
        }
        let (_, builds, _) = walk_sized(dir, 100);
        assert_eq!(builds.len(), 2);
        assert!(builds.iter().all(|(p, bytes)| *bytes == size(p)));
    }
}
