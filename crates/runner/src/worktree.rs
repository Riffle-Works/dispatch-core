//! A git worktree and branch per run, and the guard that keeps worktrees
//! from filling the disk.
//!
//! Each run works on `dispatch/<task>-<run>`, branched from the project's
//! base at dispatch time (its fetched upstream when the local base is stale), in its own folder under the core's state
//! directory. Nothing a run does is visible to another run until it lands.

use std::path::{Path, PathBuf};

use kernel::rpc::{ErrorKind, RpcError};
use serde::{Deserialize, Serialize};

use crate::git::{git, git_lines, git_ok};

/// The default budget for every worktree together: 20 GiB.
pub const DEFAULT_BUDGET: u64 = 20 * 1024 * 1024 * 1024;
/// How many entries one size measurement looks at before it stops.
const MAX_ENTRIES: usize = 200_000;

/// Where a run works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    /// The branch it was cut from, and that branch's commit at the time.
    pub base: String,
    pub base_sha: String,
    /// The base's upstream at dispatch, fetched first, when it tracks one:
    /// how far behind it the base was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<crate::upstream::Upstream>,
    /// For a project that is a folder inside its repo (`apps/web` of a
    /// monorepo): that folder, relative to the repo. The run works there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
}

impl Worktree {
    /// The folder the run's agent and checks work in: the worktree, or the
    /// project's folder inside it.
    pub fn dir(&self) -> String {
        match &self.subdir {
            Some(sub) => Path::new(&self.path)
                .join(sub)
                .to_string_lossy()
                .into_owned(),
            None => self.path.clone(),
        }
    }

    /// A path relative to the repo, as the project names it: relative to
    /// its folder, with `../` for a path outside it.
    pub fn to_project(&self, file: &str) -> String {
        project_relative(self.subdir.as_deref(), file)
    }
}

/// `file`, relative to the repo, made relative to the project folder
/// `subdir` (none: the repo itself).
pub fn project_relative(subdir: Option<&str>, file: &str) -> String {
    let Some(sub) = subdir
        .map(|s| s.trim_matches('/'))
        .filter(|s| !s.is_empty())
    else {
        return file.to_owned();
    };
    if let Some(rest) = file.strip_prefix(sub).and_then(|r| r.strip_prefix('/')) {
        return rest.to_owned();
    }
    let up = "../".repeat(sub.split('/').count());
    format!("{up}{file}")
}

/// The project folder `repo` relative to its git repo's top level: `None`
/// when it is the top level itself.
pub fn prefix(repo: &Path) -> Option<String> {
    let p = git(repo, &["rev-parse", "--show-prefix"]).ok()?;
    let p = p.trim().trim_end_matches('/');
    (!p.is_empty()).then(|| p.to_owned())
}

/// The branch a run works on.
pub fn branch_name(task: &str, run: &str) -> String {
    format!("dispatch/{task}-{run}")
}

/// The project's base branch: the branch its checkout is on.
pub fn base_branch(repo: &Path) -> Result<String, RpcError> {
    git(repo, &["symbolic-ref", "--short", "HEAD"]).map_err(|err| {
        RpcError::invalid_params(format!(
            "{} is not on a branch, so a run has nothing to start from ({})",
            repo.display(),
            err.message
        ))
    })
}

/// A directory's size in bytes, by a bounded walk that never follows a
/// symlink. The second value is true when the walk stopped early, so the
/// size is a floor.
pub fn dir_size(root: &Path) -> (u64, bool) {
    let mut bytes = 0;
    let mut seen = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return (bytes, true);
            }
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            bytes += meta.len();
            if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    (bytes, false)
}

/// What to do when run worktrees use up their budget.
pub const BUDGET_HINT: &str = "See what can go with `dispatch-core worktrees clean --dry-run`, then free it \
     with `dispatch-core worktrees clean`; or raise `runner.worktreeBudget` in \
     .dispatch/config.yml.";

/// Refuse a new worktree when the ones there already use the budget.
pub fn check_budget(used: u64, budget: u64) -> Result<(), RpcError> {
    if used < budget {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorKind::Unavailable,
        format!(
            "run worktrees already use {} MiB of their {} MiB budget",
            used / (1024 * 1024),
            budget / (1024 * 1024)
        ),
    )
    .hint(BUDGET_HINT))
}

/// The runs' worktrees, under one folder.
#[derive(Debug, Clone)]
pub struct Worktrees {
    pub root: PathBuf,
    /// Runs' worktrees outside `root` (made before the folder changed):
    /// they count toward the budget too.
    pub elsewhere: Vec<PathBuf>,
}

impl Worktrees {
    /// Cut a branch for `run` from the project's base and check it out in a
    /// new folder.
    pub fn create(
        &self,
        repo: &Path,
        task: &str,
        run: &str,
        budget: u64,
    ) -> Result<Worktree, RpcError> {
        self.create_on(repo, task, run, budget, None)
    }

    /// The same, cut from `base` (a milestone's branch) instead of the
    /// branch the project's checkout is on.
    pub fn create_on(
        &self,
        repo: &Path,
        task: &str,
        run: &str,
        budget: u64,
        base: Option<&str>,
    ) -> Result<Worktree, RpcError> {
        std::fs::create_dir_all(&self.root)
            .map_err(|err| RpcError::internal(format!("create {}: {err}", self.root.display())))?;
        let used =
            dir_size(&self.root).0 + self.elsewhere.iter().map(|p| dir_size(p).0).sum::<u64>();
        check_budget(used, budget)?;
        let (base, base_sha, upstream) = if let Some(b) = base {
            (b.to_owned(), git(repo, &["rev-parse", b])?, None)
        } else {
            let base = base_branch(repo)?;
            let upstream = crate::upstream::check(repo, &base);
            let from = match &upstream {
                Some(u) if u.from_upstream => u.name.as_str(),
                _ => "HEAD",
            };
            (base, git(repo, &["rev-parse", from])?, upstream)
        };
        let path = self.root.join(run);
        let branch = branch_name(task, run);
        let shown = path.to_string_lossy().into_owned();
        crate::git::exclude(repo, &format!("{}/", crate::leftovers::SCRATCH))?;
        git(repo, &["worktree", "add", "-b", &branch, &shown, &base_sha])?;
        Ok(Worktree {
            path: shown,
            branch,
            base,
            base_sha,
            upstream,
            subdir: prefix(repo),
        })
    }

    /// Remove a run's folder and, unless `keep_branch`, its branch.
    pub fn remove(repo: &Path, wt: &Worktree, keep_branch: bool) -> Result<(), RpcError> {
        if Path::new(&wt.path).exists() {
            git(repo, &["worktree", "remove", "--force", &wt.path])?;
        }
        git_ok(repo, &["worktree", "prune"]);
        if !keep_branch && git_ok(repo, &["rev-parse", "--verify", &wt.branch]) {
            git(repo, &["branch", "-D", &wt.branch])?;
        }
        Ok(())
    }
}

/// Files the run's commits changed since its base.
pub fn changed_files(wt: &Worktree) -> Result<Vec<String>, RpcError> {
    git_lines(
        Path::new(&wt.path),
        &["diff", "--name-only", &wt.base_sha, "HEAD"],
    )
}

/// Whether the run changed nothing at all, committed or not.
pub fn untouched(wt: &Worktree) -> Result<bool, RpcError> {
    Ok(uncommitted(wt)?.is_empty() && changed_files(wt)?.is_empty())
}

/// Files changed but not committed, untracked ones included.
pub fn uncommitted(wt: &Worktree) -> Result<Vec<String>, RpcError> {
    Ok(git_lines(Path::new(&wt.path), &["status", "--porcelain"])?
        .into_iter()
        .map(|l| l.get(3..).unwrap_or("").to_owned())
        .collect())
}

/// The run's head commit.
pub fn head(wt: &Worktree) -> Result<String, RpcError> {
    git(Path::new(&wt.path), &["rev-parse", "HEAD"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_refuses_only_when_used_up() {
        assert!(check_budget(10, 11).is_ok());
        let err = check_budget(11, 11).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert!(err.message.contains("budget"));
        assert!(
            err.hint
                .contains("`dispatch-core worktrees clean --dry-run`")
        );
        assert!(err.hint.contains("`dispatch-core worktrees clean`"));
        assert!(!err.hint.contains("run remove"), "{}", err.hint);
    }

    #[test]
    fn a_subfolder_project_names_repo_paths_from_its_own_folder() {
        assert_eq!(project_relative(None, "src/a.rs"), "src/a.rs");
        let sub = Some("apps/web");
        assert_eq!(project_relative(sub, "apps/web/src/a.ts"), "src/a.ts");
        assert_eq!(
            project_relative(sub, "packages/core/x.ts"),
            "../../packages/core/x.ts"
        );
        assert_eq!(
            project_relative(sub, "apps/webby/x.ts"),
            "../../apps/webby/x.ts",
            "a sibling with the same start is outside"
        );
    }

    #[test]
    fn branches_name_the_task_and_the_run() {
        assert_eq!(branch_name("t-1", "r-2"), "dispatch/t-1-r-2");
    }
}
