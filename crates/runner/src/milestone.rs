//! Milestones: a plan's tasks under one milestone. By default
//! (`milestone.prs: branch`) each task's pull request goes into the
//! milestone's own branch, `milestone/<id>`, cut lazily by the first
//! child's dispatch, and once every child is in, the milestone gets one
//! pull request into the default branch, opened on its own. With
//! `milestone.prs: main` each task's pull request goes straight into the
//! default branch and the milestone is landed when its last child lands.
//! `docs/design/milestone-branches.md` in today's repo is the reference.

use std::path::Path;

use kernel::Kernel;
use kernel::methods::Caller;
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::config::{MilestonePrs, RunnerConfig};
use crate::forge::{Forge, OpenPull};
use crate::git::{git, git_ok};
use crate::model::Run;
use crate::pipeline::Ctx;
use crate::runtime::{Runner, operator};
use crate::start::{ProjectRef, text};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "runner/0003-milestone-prs",
    sql: "CREATE TABLE milestone_prs (
              project TEXT NOT NULL,
              milestone TEXT NOT NULL,
              number INTEGER NOT NULL,
              url TEXT NOT NULL,
              state TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, milestone)
          );",
}];

/// A milestone's integration branch.
pub fn branch(id: &str) -> String {
    format!("milestone/{id}")
}

/// The base a child of `milestone` dispatches from: its branch, cut from
/// the project's base the first time and kept level with `remote`'s.
pub fn ensure_branch(repo: &Path, milestone: &str, remote: &str) -> Result<String, RpcError> {
    let name = branch(milestone);
    let has_remote = git_ok(repo, &["remote", "get-url", remote]);
    if has_remote {
        let _ = git(repo, &["fetch", "-q", remote]);
        let theirs = format!("{remote}/{name}");
        if git_ok(repo, &["rev-parse", "--verify", "-q", &theirs]) {
            // Only forward: a branch merged into here (`landing.local`)
            // keeps what the remote has not seen.
            let local = format!("refs/heads/{name}");
            let behind = !git_ok(repo, &["rev-parse", "--verify", "-q", &local])
                || git_ok(repo, &["merge-base", "--is-ancestor", &local, &theirs]);
            if behind {
                git(repo, &["branch", "-f", &name, &theirs])?;
            }
            return Ok(name);
        }
    }
    if !git_ok(
        repo,
        &["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")],
    ) {
        let default = crate::worktree::base_branch(repo)?;
        let from = if has_remote {
            format!("{remote}/{default}")
        } else {
            default
        };
        git(repo, &["branch", &name, &from])?;
    }
    if has_remote {
        git(
            repo,
            &["push", "-q", remote, &format!("{name}:refs/heads/{name}")],
        )?;
    }
    Ok(name)
}

/// The milestone a task is a child of: its `parent`, or else the one its
/// `milestone` names, when that is a milestone on the task's own board. A
/// milestone on another board has no branch in this repo, so a task under
/// it works and lands as a lone task.
pub fn parent_milestone(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    task: &Value,
) -> Option<String> {
    ["parent", "milestone"].iter().find_map(|field| {
        let named = task["fields"][field].as_str()?;
        let found = runner
            .op(
                kernel,
                "task.ref",
                json!({ "project": project, "text": named }),
            )
            .ok()?;
        let found = found.get("found").filter(|f| f["project"] == project)?;
        let id = found["id"].as_str()?;
        let p = crate::start::task(runner, kernel, project, id).ok()?;
        (p["fields"]["kind"] == "milestone").then(|| id.to_owned())
    })
}

/// The children of a milestone, every status included, from every board
/// `caller` may read (its own first): each carries its `project`. A
/// milestone that is not on `project`'s board (it moved, or never was) is
/// not found.
pub fn children(
    kernel: &Kernel,
    caller: Caller,
    project: &str,
    milestone: &str,
) -> Result<Vec<Value>, RpcError> {
    let listed = kernel.call(
        caller,
        "task.children",
        json!({ "project": project, "id": milestone }),
    )?;
    Ok(listed["tasks"].as_array().cloned().unwrap_or_default())
}

/// The same, only those on the milestone's own board: what its branch,
/// its dispatch and its landing cover. Read as the operator: the core
/// itself dispatches and lands.
pub fn children_here(
    kernel: &Kernel,
    project: &str,
    milestone: &str,
) -> Result<Vec<Value>, RpcError> {
    let mut kids = children(kernel, operator(), project, milestone)?;
    kids.retain(|t| t["project"] == project);
    Ok(kids)
}

/// Refuse to land a milestone with a child not done, or a run still based
/// on its branch.
fn check_ready(
    kernel: &Kernel,
    project: &str,
    milestone: &str,
    config: &RunnerConfig,
) -> Result<(), RpcError> {
    let pending: Vec<String> = children_here(kernel, project, milestone)?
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

/// The milestone's open pull request, if it has one.
fn recorded(
    kernel: &Kernel,
    project: &str,
    milestone: &str,
) -> Result<Option<(u64, String)>, RpcError> {
    kernel.read(|c| {
        Ok(c.query_row(
            "SELECT number, url FROM milestone_prs
             WHERE project = ?1 AND milestone = ?2 AND state = 'open'",
            [project, milestone],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
        .map(|(n, url)| (u64::try_from(n).unwrap_or(0), url)))
    })
}

/// Every milestone pull request still open: (project, milestone).
pub fn open_prs(kernel: &Kernel) -> Result<Vec<(String, String)>, RpcError> {
    kernel.read(|c| {
        let mut stmt =
            c.prepare("SELECT project, milestone FROM milestone_prs WHERE state = 'open'")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

/// Land a milestone once every child is done: open its one pull request
/// into the default branch (or answer the one it has); with no GitHub and
/// `landing.local`, merge its branch into the default branch here.
pub fn land(
    runner: &Runner,
    kernel: &Kernel,
    project: &ProjectRef,
    milestone: &str,
) -> Result<Value, RpcError> {
    let repo = Path::new(&project.path);
    let config = RunnerConfig::read(repo)?;
    let m = crate::start::task(runner, kernel, &project.id, milestone)?;
    if config.milestone_prs == MilestonePrs::Main {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            "this project's tasks open their pull requests into the default branch \
             (`milestone.prs: main`); the milestone has nothing of its own to land",
        ));
    }
    check_ready(kernel, &project.id, milestone, &config)?;
    if let Some((number, url)) = recorded(kernel, &project.id, milestone)? {
        return Ok(json!({ "milestone": milestone, "pr": number, "url": url }));
    }
    let name = branch(milestone);
    let default = crate::worktree::base_branch(repo)?;
    let title = format!(
        "Milestone {milestone}: {}",
        crate::text::inline(text(&m, "title"))
    );
    let forge = runner.forge();
    let connected = forge.as_ref().and_then(|f| f.repo(kernel, &project.id));
    if let (Some(forge), Some(_)) = (forge, connected) {
        let body = format!(
            "Every task of milestone `{milestone}` (Dispatch project `{}`) is in `{name}`. \
             This pull request lands them on `{default}` together.\n\nOpened by Dispatch.\n",
            project.id
        );
        let made = match forge.find(kernel, &project.id, &name) {
            Ok(Some(p)) => Ok(p),
            _ => forge.open(
                kernel,
                &project.id,
                &OpenPull {
                    title,
                    head: name.clone(),
                    base: default.clone(),
                    body,
                },
            ),
        };
        let p = made.map_err(|why| {
            RpcError::new(
                ErrorKind::Unavailable,
                format!("GitHub did not open the milestone's pull request: {why}"),
            )
        })?;
        kernel.write(|w| {
            w.conn().execute(
                "INSERT OR REPLACE INTO milestone_prs (project, milestone, number, url, state, at_ms)
                 VALUES (?1, ?2, ?3, ?4, 'open', ?5)",
                (
                    &project.id,
                    milestone,
                    i64::try_from(p.number).unwrap_or(0),
                    &p.url,
                    kernel::now_ms(),
                ),
            )?;
            Ok(())
        })?;
        let _ = runner.op(
            kernel,
            "task.set",
            json!({ "project": project.id, "id": milestone,
                    "status": config.statuses.roles.review,
                    "fields": { "pullRequest": { "number": p.number, "url": p.url } } }),
        );
        runner.op(
            kernel,
            "task.comment",
            json!({ "project": project.id, "id": milestone,
                    "text": format!("Opened pull request #{} from {name} into {default}: {}", p.number, p.url) }),
        )?;
        return Ok(json!({ "milestone": milestone, "pr": p.number, "url": p.url }));
    }
    if !config.land_local {
        return Err(RpcError::new(
            ErrorKind::Unavailable,
            crate::landing::no_github(&project.id, false),
        ));
    }
    let scratch = runner.worktrees.root.join(format!("land-{milestone}"));
    let message = format!("Land milestone {milestone}: {}", text(&m, "title"));
    let sha = crate::merge::merge_into(repo, &scratch, &name, &default, &message)?;
    let _ = git(repo, &["branch", "-D", &name]);
    landed(
        runner,
        kernel,
        &project.id,
        milestone,
        &config,
        &format!("Landed {name} on {default} here as {sha}."),
    )?;
    Ok(json!({ "milestone": milestone, "landed": sha, "onto": default }))
}

/// Mark a milestone landed, saying how.
fn landed(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    milestone: &str,
    config: &RunnerConfig,
    said: &str,
) -> Result<(), RpcError> {
    runner.op(
        kernel,
        "task.set",
        json!({ "project": project, "id": milestone, "status": config.statuses.roles.landed }),
    )?;
    runner.op(
        kernel,
        "task.comment",
        json!({ "project": project, "id": milestone, "text": said }),
    )?;
    Ok(())
}

/// A child landed: once every child of its milestone is in, open the
/// milestone's pull request (`branch`), or mark it landed (`main`). What
/// cannot happen yet is left for `milestone.land`.
pub(crate) fn child_landed(cx: &Ctx<'_>, run: &Run) {
    let Ok(t) = crate::start::task(cx.runner, cx.kernel, &run.project, &run.task) else {
        return;
    };
    let Some(m) = parent_milestone(cx.runner, cx.kernel, &run.project, &t) else {
        return;
    };
    match cx.config.milestone_prs {
        MilestonePrs::Main => {
            if check_ready(cx.kernel, &run.project, &m, &cx.config).is_ok() {
                let _ = landed(
                    cx.runner,
                    cx.kernel,
                    &run.project,
                    &m,
                    &cx.config,
                    "Every task of this milestone landed.",
                );
            }
        }
        MilestonePrs::Branch => {
            let project = ProjectRef {
                id: run.project.clone(),
                name: run.project.clone(),
                path: cx.project.clone(),
            };
            let connected = cx
                .runner
                .forge()
                .and_then(|f| f.repo(cx.kernel, &run.project))
                .is_some();
            if connected && let Ok(v) = land(cx.runner, cx.kernel, &project, &m) {
                let _ = cx.log(
                    &run.id,
                    "merge",
                    &format!(
                        "every task of {m} is in: opened its pull request #{}",
                        v["pr"]
                    ),
                );
            }
        }
    }
}

/// Look at a milestone's pull request: merged lands the milestone; closed
/// unmerged leaves it for a person.
pub(crate) fn watch(
    cx: &Ctx<'_>,
    forge: &dyn Forge,
    project: &str,
    milestone: &str,
) -> Result<(), RpcError> {
    let Some((number, _)) = recorded(cx.kernel, project, milestone)? else {
        return Ok(());
    };
    let now = forge
        .get(cx.kernel, project, number)
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    let state = if now.merged {
        "merged"
    } else if now.state == "closed" {
        "closed"
    } else {
        return Ok(());
    };
    cx.kernel.write(|w| {
        w.conn().execute(
            "UPDATE milestone_prs SET state = ?3 WHERE project = ?1 AND milestone = ?2",
            [project, milestone, state],
        )?;
        Ok(())
    })?;
    if now.merged {
        let _ = git(
            Path::new(&cx.project),
            &["branch", "-D", &branch(milestone)],
        );
        landed(
            cx.runner,
            cx.kernel,
            project,
            milestone,
            &cx.config,
            &format!("Pull request #{number} merged; the milestone landed."),
        )
    } else {
        cx.runner.op(
            cx.kernel,
            "task.comment",
            json!({ "project": project, "id": milestone,
                    "text": format!("Pull request #{number} was closed without merging.") }),
        )?;
        Ok(())
    }
}

/// A child's phase in its milestone, from its status and its latest run.
pub fn phase(status_done: bool, status: &str, run: Option<&Run>) -> String {
    if status_done {
        return status.to_owned();
    }
    match run {
        Some(r) => crate::store::text_of(&serde_json::to_value(r.state).unwrap_or_default()),
        None => "waiting".into(),
    }
}
