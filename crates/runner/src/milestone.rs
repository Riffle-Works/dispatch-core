//! Milestones: a plan's tasks under one milestone, landing on its own
//! integration branch, `milestone/<id>`, and the milestone landing on the
//! default branch as one merge. `docs/design/milestone-branches.md` in
//! today's repo is the reference: the branch is cut lazily by the first
//! child's dispatch, only ever moves forward, and landing it is a person's
//! act once every child is done.

use std::path::Path;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::git::{git, git_ok};
use crate::runtime::Runner;
use crate::start::{ProjectRef, text};

/// A milestone's integration branch.
pub fn branch(id: &str) -> String {
    format!("milestone/{id}")
}

fn has_origin(repo: &Path) -> bool {
    git_ok(repo, &["remote", "get-url", "origin"])
}

/// The base a child of `milestone` dispatches from: its branch, cut from
/// the project's base the first time and kept level with the origin's.
pub fn ensure_branch(repo: &Path, milestone: &str) -> Result<String, RpcError> {
    let name = branch(milestone);
    let origin = has_origin(repo);
    if origin {
        let _ = git(repo, &["fetch", "-q", "origin"]);
        let remote = format!("origin/{name}");
        if git_ok(repo, &["rev-parse", "--verify", "-q", &remote]) {
            git(repo, &["branch", "-f", &name, &remote])?;
            return Ok(name);
        }
    }
    if !git_ok(
        repo,
        &["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")],
    ) {
        let default = crate::worktree::base_branch(repo)?;
        let from = if origin {
            format!("origin/{default}")
        } else {
            default
        };
        git(repo, &["branch", &name, &from])?;
    }
    if origin {
        git(
            repo,
            &["push", "-q", "origin", &format!("{name}:refs/heads/{name}")],
        )?;
    }
    Ok(name)
}

/// The milestone a task is a child of, if its parent is one.
pub fn parent_milestone(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    task: &Value,
) -> Option<String> {
    let parent = task["fields"]["parent"].as_str()?;
    let p = crate::start::task(runner, kernel, project, parent).ok()?;
    (p["fields"]["kind"] == "milestone").then(|| parent.to_owned())
}

/// The children of a milestone, every status included.
pub fn children(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    milestone: &str,
) -> Result<Vec<Value>, RpcError> {
    let listed = runner.op(
        kernel,
        "task.list",
        json!({ "project": project, "parent": milestone, "all": true }),
    )?;
    Ok(listed["tasks"].as_array().cloned().unwrap_or_default())
}

/// Refuse to land a milestone with a child not done, or a run still based
/// on its branch.
fn check_ready(
    runner: &Runner,
    kernel: &Kernel,
    project: &ProjectRef,
    milestone: &str,
    config: &crate::config::RunnerConfig,
) -> Result<(), RpcError> {
    let pending: Vec<String> = children(runner, kernel, &project.id, milestone)?
        .iter()
        .filter(|c| !config.statuses.is_done(text(c, "status")))
        .map(|c| c["id"].as_str().unwrap_or("?").to_owned())
        .collect();
    if !pending.is_empty() {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!(
                "milestone {milestone} has children not done: {}",
                pending.join(", ")
            ),
        )
        .hint("A milestone lands once every child is done or dropped."));
    }
    let name = branch(milestone);
    let live = kernel
        .read(crate::store::list)?
        .into_iter()
        .any(|r| r.worktree.base == name && !r.state.is_over());
    if live {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("a run based on {name} is still live"),
        ));
    }
    Ok(())
}

/// Land a milestone: every child done, then one `--no-ff` merge of its
/// branch onto the default branch, and the branch removed.
pub fn land(
    runner: &Runner,
    kernel: &Kernel,
    project: &ProjectRef,
    milestone: &str,
) -> Result<Value, RpcError> {
    let repo = Path::new(&project.path);
    let config = crate::config::RunnerConfig::read(repo)?;
    let m = crate::start::task(runner, kernel, &project.id, milestone)?;
    check_ready(runner, kernel, project, milestone, &config)?;
    let name = branch(milestone);
    let origin = has_origin(repo);
    let default = crate::worktree::base_branch(repo)?;
    if origin {
        git(repo, &["fetch", "-q", "origin"])?;
    }
    let (tip, onto) = if origin {
        (format!("origin/{name}"), format!("origin/{default}"))
    } else {
        (name.clone(), default.clone())
    };
    let scratch = runner.worktrees.root.join(format!("land-{milestone}"));
    let scratch_path = scratch.to_string_lossy().into_owned();
    std::fs::create_dir_all(&runner.worktrees.root).map_err(|e| {
        RpcError::internal(format!("create {}: {e}", runner.worktrees.root.display()))
    })?;
    git(
        repo,
        &["worktree", "add", "-q", "--detach", &scratch_path, &onto],
    )?;
    let message = format!("Land milestone {milestone}: {}", text(&m, "title"));
    let merged = git(
        &scratch,
        &[
            "-c",
            "user.name=Dispatch",
            "-c",
            "user.email=dispatch@localhost",
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &message,
            &tip,
        ],
    )
    .and_then(|_| git(&scratch, &["rev-parse", "HEAD"]));
    let landed = merged.and_then(|sha| {
        if origin {
            git(
                &scratch,
                &[
                    "push",
                    "-q",
                    "origin",
                    &format!("HEAD:refs/heads/{default}"),
                ],
            )?;
            let _ = git(repo, &["push", "-q", "origin", "--delete", &name]);
            let _ = git(repo, &["fetch", "-q", "origin"]);
        } else if git(repo, &["symbolic-ref", "--short", "HEAD"]).ok() == Some(default.clone()) {
            git(repo, &["merge", "-q", "--ff-only", &sha])?;
        } else {
            git(repo, &["branch", "-f", &default, &sha])?;
        }
        Ok(sha)
    });
    let _ = git(repo, &["worktree", "remove", "--force", &scratch_path]);
    let sha = landed?;
    let _ = git(repo, &["branch", "-D", &name]);
    let landed_status = config.statuses.roles.landed.clone();
    runner.op(
        kernel,
        "task.set",
        json!({ "project": project.id, "id": milestone, "status": landed_status }),
    )?;
    runner.op(
        kernel,
        "task.comment",
        json!({ "project": project.id, "id": milestone,
                "text": format!("Landed {name} on {default} as {sha}.") }),
    )?;
    Ok(json!({ "milestone": milestone, "landed": sha, "onto": default }))
}

/// A child's phase in its milestone, from its status and its latest run.
pub fn phase(status_done: bool, status: &str, run: Option<&crate::model::Run>) -> String {
    if status_done {
        return status.to_owned();
    }
    match run {
        Some(r) => crate::store::text_of(&serde_json::to_value(r.state).unwrap_or_default()),
        None => "waiting".into(),
    }
}
