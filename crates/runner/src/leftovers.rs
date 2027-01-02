//! What an agent left uncommitted when its turn ended: the runner commits
//! it, so it can be checked and pushed. Scratch folders are never part of
//! it, and a large binary (build output, most likely) is left where it is
//! and named.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;

use kernel::rpc::RpcError;

use crate::git::{git, git_ok, git_stdin};
use crate::merge::IDENTITY;
use crate::worktree::Worktree;

/// The folder agents keep throwaway files in, wherever it is in a worktree.
pub const SCRATCH: &str = ".dispatch-scratch";
/// The largest binary the runner commits by itself: 1 MiB.
pub const MAX_BINARY: u64 = 1024 * 1024;
/// How much of a file says whether it is binary, as git decides it.
const SNIFF: u64 = 8000;
/// How many files left uncommitted are named.
const NAMED: usize = 5;

/// A binary over [`MAX_BINARY`], left uncommitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// Relative to the worktree.
    pub path: String,
    pub bytes: u64,
}

/// What became of the work an agent left uncommitted.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// Whether any of it was committed.
    pub committed: bool,
    pub held: Vec<Held>,
}

/// `held` in one line; none when nothing was held back.
pub fn said(held: &[Held]) -> Option<String> {
    if held.is_empty() {
        return None;
    }
    let mib = |bytes: u64| {
        let tenths = bytes * 10 / (1024 * 1024);
        format!("{}.{} MiB", tenths / 10, tenths % 10)
    };
    let named: Vec<String> = held
        .iter()
        .take(NAMED)
        .map(|h| format!("{} ({})", h.path, mib(h.bytes)))
        .collect();
    let mut text = format!(
        "left uncommitted, binaries over {} MiB: {}",
        MAX_BINARY / (1024 * 1024),
        named.join(", ")
    );
    if held.len() > NAMED {
        let _ = write!(text, " and {} more", held.len() - NAMED);
    }
    Some(text)
}

/// Whether `path` is a scratch folder, or in one.
fn is_scratch(path: &str) -> bool {
    path.split('/').any(|part| part == SCRATCH)
}

/// The size of the file at `path`, when it is a binary over [`MAX_BINARY`].
fn large_binary(path: &Path) -> Option<u64> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() <= MAX_BINARY {
        return None;
    }
    let mut start = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(SNIFF).read_to_end(&mut start).ok()?;
    start.contains(&0).then_some(meta.len())
}

/// The paths a `-z` listing names.
fn paths(dir: &Path, args: &[&str]) -> Result<BTreeSet<String>, RpcError> {
    Ok(git(dir, args)?
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Whether a merge is under way that no commit has ended.
fn merging(dir: &Path) -> bool {
    git_ok(dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
}

/// Every path that differs from the last commit, untracked ones included.
/// In a merge not yet committed, what came as the other side has it is not
/// the run's own.
fn left(dir: &Path) -> Result<BTreeSet<String>, RpcError> {
    let differs = |from| paths(dir, &["diff", "-z", "--name-only", "--no-renames", from]);
    let mut all = differs("HEAD")?;
    // Staged, but since removed or changed back in the folder.
    all.extend(paths(
        dir,
        &[
            "diff",
            "-z",
            "--name-only",
            "--no-renames",
            "--cached",
            "HEAD",
        ],
    )?);
    if merging(dir) {
        let other = differs("MERGE_HEAD")?;
        all.retain(|p| other.contains(p));
    }
    all.extend(paths(
        dir,
        &["ls-files", "-z", "--others", "--exclude-standard"],
    )?);
    Ok(all)
}

/// Commit what the agent of `run` left uncommitted, but for scratch folders
/// and large binaries: those stay in the worktree as they are.
pub fn commit(wt: &Worktree, run: &str) -> Result<Leftovers, RpcError> {
    let dir = Path::new(&wt.path);
    let left = left(dir)?;
    // A merge is left too, though all it brings is the other side's.
    let merging = merging(dir);
    if left.is_empty() && !merging {
        return Ok(Leftovers::default());
    }
    let held: Vec<Held> = left
        .into_iter()
        .filter(|path| !is_scratch(path))
        .filter_map(|path| {
            let bytes = large_binary(&dir.join(&path))?;
            Some(Held { path, bytes })
        })
        .collect();
    stage(dir, &held)?;
    let committed = merging || !git_ok(dir, &["diff", "--cached", "--quiet", "HEAD"]);
    if committed {
        let mut args = IDENTITY.to_vec();
        let message = format!("Uncommitted work from run {run}");
        args.extend(["commit", "-q", "-m", message.as_str()]);
        git(dir, &args)?;
    }
    Ok(Leftovers { committed, held })
}

/// Stage everything in `dir` but scratch folders and `held`, which are
/// unstaged if the agent staged them.
fn stage(dir: &Path, held: &[Held]) -> Result<(), RpcError> {
    // On git's stdin: a command line has only so much room.
    let run = |command: &[&str], specs: &str| {
        let mut args = command.to_vec();
        args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        git_stdin(dir, &args, specs.as_bytes())
    };
    // Globs: git refuses to leave out an ignored path named literally.
    let scratch = |magic: &str| format!(":({magic})**/{SCRATCH}\0:({magic})**/{SCRATCH}/**\0");

    let mut out = scratch("top,glob");
    for h in held {
        let _ = write!(out, ":(top,literal){}\0", h.path);
    }
    run(&["reset", "-q"], &out)?;

    let mut add = format!(":(top)\0{}", scratch("top,exclude,glob"));
    for h in held {
        // Unstaged and ignored, it is left out already.
        if !git_ok(dir, &["check-ignore", "-q", "--", &h.path]) {
            let _ = write!(add, ":(top,exclude,literal){}\0", h.path);
        }
    }
    run(&["add", "-A"], &add)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_folder_is_known_by_its_whole_name_at_any_depth() {
        assert!(is_scratch(".dispatch-scratch/a/b.o"));
        assert!(is_scratch("apps/web/.dispatch-scratch/b.o"));
        assert!(!is_scratch("src/.dispatch-scratch.rs"));
        assert!(!is_scratch("a/my.dispatch-scratch/b"));
    }
}
