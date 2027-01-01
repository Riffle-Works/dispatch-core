//! Finding worktrees and the facts `rules` decides on: git's worktree
//! list per project, whether each is dirty, merged or unpushed, how long
//! it has been idle, and which build output in it git ignores.
//!
//! Every git call here reads: `GIT_OPTIONAL_LOCKS=0` keeps `git status`
//! from refreshing the index, so looking never makes a worktree look busy.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use super::rules::{Commits, Facts, Origin, RunNow};

/// Folders that are build output when git ignores them.
pub const BUILD_DIRS: &[&str] = &["target", "node_modules", ".next"];
/// How many entries one walk of a worktree's source looks at, at most.
pub(super) const MAX_SOURCE_ENTRIES: usize = 500_000;

/// One linked worktree of a project (never its main checkout).
#[derive(Debug, Clone)]
pub struct Found {
    pub path: PathBuf,
    /// The project's main checkout.
    pub repo: PathBuf,
    pub project: String,
    /// `None` when detached.
    pub branch: Option<String>,
    pub locked: bool,
}

/// Run a reading git command; its trimmed stdout when it succeeds.
pub(crate) fn read_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A project's linked worktrees, from `git worktree list --porcelain`. The
/// first entry is the main checkout and is never returned; bare and
/// missing (`prunable`) entries are skipped.
pub fn list(repo: &Path, project: &str) -> Vec<Found> {
    let Some(text) = read_git(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    parse_list(&text, repo, project)
}

/// The parsing half of [`list`].
pub fn parse_list(text: &str, repo: &Path, project: &str) -> Vec<Found> {
    let mut found = Vec::new();
    for (i, block) in text.split("\n\n").enumerate() {
        let mut path = None;
        let (mut branch, mut locked, mut skip) = (None, false, i == 0);
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                // Git writes `C:/a/b`; taken apart and put together it is
                // the path every other program here has.
                "worktree" => path = Some(Path::new(value).components().collect::<PathBuf>()),
                "branch" => {
                    branch = Some(value.trim_start_matches("refs/heads/").to_owned());
                }
                "locked" => locked = true,
                "bare" | "prunable" => skip = true,
                _ => {}
            }
        }
        if let (Some(path), false) = (path, skip) {
            found.push(Found {
                path,
                repo: repo.to_path_buf(),
                project: project.to_owned(),
                branch,
                locked,
            });
        }
    }
    found
}

/// The branches a worktree's work counts as merged into: the main
/// checkout's branch and its upstream, and the remote's default branch.
fn bases(repo: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(b) = read_git(repo, &["symbolic-ref", "--short", "HEAD"]) {
        if let Some(up) = read_git(
            repo,
            &["rev-parse", "--abbrev-ref", &format!("{b}@{{upstream}}")],
        ) {
            out.push(up);
        }
        out.push(b);
    }
    if let Some(d) = read_git(
        repo,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        out.push(d);
    }
    out.dedup();
    out
}

/// Whether `dir`'s head is in one of `bases`, every one of its commits is
/// there by patch id (cherry-picked), or every file its commits changed
/// reads the same there now (what a squash merge leaves).
fn merged(dir: &Path, bases: &[String]) -> bool {
    bases.iter().any(|base| {
        if read_git(dir, &["merge-base", "--is-ancestor", "HEAD", base]).is_some() {
            return true;
        }
        if read_git(dir, &["cherry", base, "HEAD"]).is_some_and(|c| all_picked(&c)) {
            return true;
        }
        let Some(fork) = read_git(dir, &["merge-base", "HEAD", base]) else {
            return false;
        };
        let Some(files) = read_git(dir, &["diff", "--name-only", &fork, "HEAD"]) else {
            return false;
        };
        let files: Vec<&str> = files.lines().filter(|l| !l.is_empty()).collect();
        if files.is_empty() {
            return false;
        }
        let mut args = vec!["diff", "--quiet", "HEAD", base.as_str(), "--"];
        args.extend(files);
        read_git(dir, &args).is_some()
    })
}

/// Whether `git cherry` lists commits and every one is already upstream
/// (`-`, a patch-id match) rather than missing (`+`).
pub fn all_picked(cherry: &str) -> bool {
    let mut lines = cherry.lines().filter(|l| !l.trim().is_empty()).peekable();
    lines.peek().is_some() && lines.all(|l| l.starts_with('-'))
}

/// The newest modification time under a worktree's source and its git
/// metadata, skipping build output and `.git`; with the build folders found
/// on the way (not yet checked against git's ignore rules).
fn walk(dir: &Path) -> (Option<SystemTime>, Vec<PathBuf>) {
    let mut newest = std::fs::symlink_metadata(dir)
        .and_then(|m| m.modified())
        .ok();
    let mut builds = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_SOURCE_ENTRIES {
                return (newest, builds);
            }
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            let name = entry.file_name();
            if meta.is_dir() && name == ".git" {
                continue;
            }
            if meta.is_dir() && BUILD_DIRS.iter().any(|b| name == *b) {
                builds.push(entry.path());
                continue;
            }
            if let Ok(t) = meta.modified() {
                newest = newest.max(Some(t));
            }
            if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    (newest, builds)
}

/// The newest of the worktree's own git files: its index, HEAD and HEAD log.
pub(super) fn git_newest(dir: &Path) -> Option<SystemTime> {
    let gitdir = PathBuf::from(read_git(dir, &["rev-parse", "--absolute-git-dir"])?);
    ["index", "HEAD", "logs/HEAD"]
        .iter()
        .filter_map(|f| {
            std::fs::metadata(gitdir.join(f))
                .and_then(|m| m.modified())
                .ok()
        })
        .max()
}

/// Of `candidates`, the ones git ignores in `dir`.
pub(super) fn ignored(dir: &Path, candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    candidates
        .into_iter()
        .filter(|p| {
            let rel = p.strip_prefix(dir).unwrap_or(p);
            read_git(dir, &["check-ignore", "-q", "--", &rel.to_string_lossy()]).is_some()
        })
        .collect()
}

/// Everything `rules` needs about one worktree, and its build folders.
#[derive(Debug)]
pub struct Looked {
    pub facts: Facts,
    pub builds: Vec<PathBuf>,
}

/// Look at one worktree. `run` is where its run stands, for a run's.
pub fn look(f: &Found, origin: Origin, run: Option<RunNow>, now: SystemTime) -> Looked {
    let dir = f.path.as_path();
    let (source_newest, candidates) = walk(dir);
    let newest = source_newest.max(git_newest(dir));
    let idle_ms = newest
        .and_then(|t| now.duration_since(t).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let dirty = super::nested::status(dir).is_none_or(|s| !s.is_empty());
    let commits = if merged(dir, &bases(&f.repo)) {
        Commits::Merged
    } else if read_git(dir, &["rev-list", "-n", "1", "HEAD", "--not", "--remotes"])
        .is_none_or(|s| !s.is_empty())
    {
        Commits::Unpushed
    } else {
        Commits::Pushed
    };
    let builds = ignored(dir, candidates);
    Looked {
        facts: Facts {
            origin,
            run,
            locked: f.locked,
            dirty,
            nested: super::nested::look(dir).unsaved,
            commits,
            idle_ms,
            has_build: !builds.is_empty(),
        },
        builds,
    }
}

/// A folder's apparent size in bytes: every file's length, never
/// following a symlink.
pub fn size(root: &Path) -> u64 {
    let mut bytes = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            bytes += meta.len();
            if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cherry_counts_as_merged_only_when_every_commit_matches() {
        assert!(all_picked("- abc\n- def\n"));
        assert!(!all_picked("- abc\n+ def\n"));
        assert!(!all_picked(""), "no commits is not a merge");
    }

    #[test]
    fn the_main_checkout_and_bare_or_missing_entries_are_never_listed() {
        let text = "worktree /r\nHEAD a\nbranch refs/heads/main\n\n\
                    worktree /w/one\nHEAD b\nbranch refs/heads/feat/x\n\n\
                    worktree /w/two\nHEAD c\ndetached\nlocked busy\n\n\
                    worktree /w/gone\nHEAD d\nbranch refs/heads/y\nprunable gitdir file points to non-existent location\n";
        let found = parse_list(text, Path::new("/r"), "p-1");
        let paths: Vec<_> = found.iter().map(|f| f.path.as_path()).collect();
        assert_eq!(paths, [Path::new("/w/one"), Path::new("/w/two")]);
        assert_eq!(found[0].branch.as_deref(), Some("feat/x"));
        assert!(found[1].branch.is_none() && found[1].locked);
    }
}
