//! Landing a run: rebase its branch onto the base as the origin has it now,
//! then put it on the origin's base branch. The pipeline runs one landing
//! at a time, so two runs never land at once; the second rebases onto the
//! first.

use std::path::Path;

use kernel::rpc::RpcError;

use crate::git::{git, git_lines, git_ok};
use crate::worktree::Worktree;

/// The committer the runner's rebases record.
const IDENTITY: [&str; 4] = [
    "-c",
    "user.name=Dispatch",
    "-c",
    "user.email=dispatch@localhost",
];

/// What became of a rebase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rebased {
    /// The branch now sits on the base's tip, this commit.
    Clean { onto: String },
    /// These files conflict; the rebase was undone.
    Conflict(Vec<String>),
}

/// Where a run lands: the origin's base branch, or the local one when the
/// project has no `origin`.
fn upstream(dir: &Path, wt: &Worktree) -> Result<(bool, String), RpcError> {
    let has_origin = git_ok(dir, &["remote", "get-url", "origin"]);
    if has_origin {
        git(dir, &["fetch", "-q", "origin", &wt.base])?;
        Ok((true, format!("origin/{}", wt.base)))
    } else {
        Ok((false, wt.base.clone()))
    }
}

/// Rebase the run's branch onto its base as it stands now.
pub fn rebase(wt: &Worktree) -> Result<Rebased, RpcError> {
    let dir = Path::new(&wt.path);
    let (_, onto) = upstream(dir, wt)?;
    let mut args = IDENTITY.to_vec();
    args.extend(["rebase", "-q", onto.as_str()]);
    if git(dir, &args).is_ok() {
        let onto = git(dir, &["rev-parse", &onto])?;
        return Ok(Rebased::Clean { onto });
    }
    let files = git_lines(dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = git(dir, &["rebase", "--abort"]);
    Ok(Rebased::Conflict(files))
}

/// Put the rebased branch on the base. With an origin, a push that the
/// origin rejects (someone landed meanwhile) is an error for the caller to
/// retry from the rebase. Without one, the project's checkout of the base
/// fast-forwards, and only when it is clean.
pub fn publish(project: &Path, wt: &Worktree) -> Result<String, RpcError> {
    let dir = Path::new(&wt.path);
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let (has_origin, _) = upstream(dir, wt)?;
    if has_origin {
        git(
            dir,
            &[
                "push",
                "-q",
                "origin",
                &format!("HEAD:refs/heads/{}", wt.base),
            ],
        )?;
        // The project's view of the origin follows.
        let _ = git(project, &["fetch", "-q", "origin", &wt.base]);
        return Ok(head);
    }
    let on_base = git(project, &["symbolic-ref", "--short", "HEAD"]).ok() == Some(wt.base.clone());
    if on_base {
        if !git_lines(project, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
            return Err(RpcError::new(
                kernel::rpc::ErrorKind::Conflict,
                format!(
                    "{} has uncommitted changes on {}",
                    project.display(),
                    wt.base
                ),
            ));
        }
        git(project, &["merge", "-q", "--ff-only", &head])?;
    } else {
        git(project, &["branch", "-f", &wt.base, &head])?;
    }
    Ok(head)
}

/// Commit anything the agent left uncommitted, so it can be reviewed and
/// landed. Whether there was anything.
pub fn commit_leftovers(wt: &Worktree, run: &str) -> Result<bool, RpcError> {
    let dir = Path::new(&wt.path);
    if git_lines(dir, &["status", "--porcelain"])?.is_empty() {
        return Ok(false);
    }
    git(dir, &["add", "-A"])?;
    let mut args = IDENTITY.to_vec();
    let message = format!("Uncommitted work from run {run}");
    args.extend(["commit", "-q", "-m", message.as_str()]);
    git(dir, &args)?;
    Ok(true)
}

/// The log, stat and diff of the run's commits, cut to `max` characters.
pub fn diff_text(wt: &Worktree, max: usize) -> Result<String, RpcError> {
    let dir = Path::new(&wt.path);
    let range = format!("{}..HEAD", wt.base_sha);
    let log = git(dir, &["log", "--format=%h %s", &range])?;
    let stat = git(dir, &["diff", "--stat", &wt.base_sha, "HEAD"])?;
    let diff = git(dir, &["diff", "-U15", &wt.base_sha, "HEAD"])?;
    let mut text = format!("{log}\n\n{stat}\n\n{diff}");
    if text.chars().count() > max {
        text = text.chars().take(max).collect();
        text.push_str("\n… (cut; read the files in your working directory)");
    }
    Ok(text)
}
