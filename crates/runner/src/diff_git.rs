//! Reading a run's changes from git, with no shell: in its worktree while
//! it has one, from its branch in the project after, and from the commits
//! it recorded once it landed. External diff drivers and textconv never
//! run, and the patch read is capped.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use kernel::rpc::{ErrorKind, RpcError};

use crate::diff::{self, RunDiff};
use crate::git::{git, git_ok};
use crate::model::Run;

/// Settings that would change what git prints, pinned.
const PINNED: &[&str] = &[
    "-c",
    "core.quotePath=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "color.ui=false",
];
/// `git diff`'s own flags: no colour, no external drivers or textconv,
/// renames found, the usual `a/` and `b/` sides.
const DIFF: &[&str] = &[
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "-M",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// Run `git diff <flags> <base> <head>` in `dir`, reading at most `cap`
/// bytes of its output. The text, and whether it was cut there.
fn diff_out(
    dir: &Path,
    flags: &[&str],
    base: &str,
    head: &str,
    cap: usize,
) -> Result<(String, bool), RpcError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(PINNED)
        .args(DIFF)
        .args(flags)
        .args([base, head, "--"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EXTERNAL_DIFF", "")
        .spawn()
        .map_err(|err| RpcError::internal(format!("run git: {err}")))?;
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
        stdout
            .take(limit)
            .read_to_end(&mut out)
            .map_err(|err| RpcError::internal(format!("read git diff: {err}")))?;
    }
    let cut = out.len() > cap;
    if cut {
        out.truncate(cap);
        let _ = child.kill();
    }
    let mut err = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut err);
    }
    let status = child
        .wait()
        .map_err(|e| RpcError::internal(format!("wait for git: {e}")))?;
    if !cut && !status.success() {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("git diff in {}: {}", dir.display(), err.trim()),
        ));
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), cut))
}

/// The base branch as the run would land on it: the origin's when there
/// is one.
fn upstream(dir: &Path, base: &str) -> String {
    let origin = format!("origin/{base}");
    if git_ok(dir, &["rev-parse", "--verify", "--quiet", &origin]) {
        origin
    } else {
        base.to_owned()
    }
}

/// Where to read the run's changes, and the two commits they lie between.
fn range(run: &Run, project: &Path) -> Result<(std::path::PathBuf, String, String), RpcError> {
    let wt = &run.worktree;
    if let Some(landed) = &run.landed {
        let base = run
            .landed_base
            .clone()
            .unwrap_or_else(|| wt.base_sha.clone());
        return Ok((project.to_path_buf(), base, landed.clone()));
    }
    let (dir, head) = if Path::new(&wt.path).is_dir() {
        let dir = Path::new(&wt.path).to_path_buf();
        let head = git(&dir, &["rev-parse", "HEAD"])?;
        (dir, head)
    } else {
        let head = git(project, &["rev-parse", "--verify", &wt.branch]).map_err(|_| {
            RpcError::not_found(format!(
                "run {} has neither its worktree nor its branch, and never landed",
                run.id
            ))
        })?;
        (project.to_path_buf(), head)
    };
    let base = git(&dir, &["merge-base", &head, &upstream(&dir, &wt.base)])
        .unwrap_or_else(|_| wt.base_sha.clone());
    Ok((dir, base, head))
}

/// The run's changes against its base, from git. `project` is the
/// project's folder.
pub fn run_diff(run: &Run, project: &Path) -> Result<RunDiff, RpcError> {
    let (dir, base, head) = range(run, project)?;
    let (listed, _) = diff_out(&dir, &["--name-status", "-z"], &base, &head, usize::MAX)?;
    let mut files = diff::name_status(&listed);
    let (counts, _) = diff_out(&dir, &["--numstat", "-z"], &base, &head, usize::MAX)?;
    diff::numstat(&mut files, &counts);
    let (patch, cut) = diff_out(&dir, &[], &base, &head, diff::MAX_BYTES)?;
    let truncated = diff::hunks(&mut files, &patch, cut, diff::MAX_LINES);
    Ok(RunDiff {
        run: run.id.clone(),
        base,
        head,
        files,
        truncated,
    })
}
