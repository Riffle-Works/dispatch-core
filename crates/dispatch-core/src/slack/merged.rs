//! Whether the fix for a task has merged into the project's own branch,
//! by what this core can see: the run that landed it, or its pull request
//! as GitHub shows it when a teammate's core or a person did the work. A
//! task moved to done by hand, with nothing merged, is not that.

use std::path::Path;

use home::rules::Task;
use kernel::Kernel;
use kernel::rpc::RpcError;
use runner::config::{MilestonePrs, RunnerConfig};
use runner::forge::Forge;
use runner::git::git_ok;
use runner::model::Run;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::homes::status_model;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// How many times a duplicate is followed to the task it is the same as.
const HOPS: usize = 5;

/// What is known of a task's fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// Not merged, as far as this core knows.
    Open,
    /// Not merged when GitHub was asked, or it did not say: no need to ask
    /// again at once.
    Asked,
    /// Merged, through this pull request when there was one.
    Merged(Option<u64>),
}

/// What the board says of a task that is done.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Closed {
    task: String,
    pull: Option<u64>,
    /// The milestone it belongs to, and that milestone's pull request.
    milestone: Option<(String, Option<u64>)>,
}

fn pull(t: &Task) -> Option<u64> {
    t.value("pullRequest")?.get("number")?.as_u64()
}

/// The done task whose fix answers `task`: itself, or the one it was marked
/// a duplicate of.
fn closed(
    kernel: &Kernel,
    board: &Board,
    project: &Project,
    task: &str,
) -> Result<Option<Closed>, RpcError> {
    let model = status_model(Path::new(&project.path))?;
    kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            let text = |t: &Task, k: &str| t.value(k).and_then(Value::as_str).map(str::to_owned);
            let mut id = task.to_owned();
            for _ in 0..HOPS {
                let Some(t) = state.live(&id) else {
                    return Ok(None);
                };
                if let Some(same) = text(t, "duplicateOf") {
                    id = same;
                    continue;
                }
                let status = text(t, "status").unwrap_or_default();
                if model.kind_of(&status) != "completed" {
                    return Ok(None);
                }
                let milestone = ["parent", "milestone"].iter().find_map(|k| {
                    let m = text(t, k)?;
                    let up = state.live(&m)?;
                    (text(up, "kind").as_deref() == Some("milestone")).then(|| (m, pull(up)))
                });
                return Ok(Some(Closed {
                    task: id,
                    pull: pull(t),
                    milestone,
                }));
            }
            Ok(None)
        })
    })
}

/// The runs of `task` that landed here, latest first.
fn landed(conn: &Connection, project: &str, task: &str) -> Result<Vec<Run>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT data FROM runs WHERE project = ?1 AND task = ?2 AND state = 'landed'
         ORDER BY n DESC",
    )?;
    let rows = stmt.query_map([project, task], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(
            serde_json::from_str(&row?)
                .map_err(|e| RpcError::internal(format!("a stored run: {e}")))?,
        );
    }
    Ok(out)
}

/// What a landed run merged into, and through which pull request; none for
/// one that finished with a report and changed nothing.
fn into(run: &Run) -> Option<(&str, Option<u64>)> {
    match &run.pr {
        Some(p) => (p.state == "merged").then_some((p.base.as_str(), Some(p.number))),
        None => run
            .landed
            .is_some()
            .then_some((run.worktree.base.as_str(), None)),
    }
}

/// Whether milestone `m`'s branch, holding `sha`, is in the project's own:
/// its pull request merged, or its commits are there.
fn milestone_in(
    kernel: &Kernel,
    project: &Project,
    m: &str,
    sha: Option<&str>,
) -> Result<Fix, RpcError> {
    let merged: Option<i64> = kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT number FROM milestone_prs
                 WHERE project = ?1 AND milestone = ?2 AND state = 'merged'",
                [project.id.as_str(), m],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    if let Some(n) = merged {
        return Ok(Fix::Merged(u64::try_from(n).ok()));
    }
    let repo = Path::new(&project.path);
    let here = sha.is_some_and(|sha| {
        runner::worktree::base_branch(repo).is_ok_and(|base| {
            base != runner::milestone::branch(m)
                && git_ok(repo, &["merge-base", "--is-ancestor", sha, &base])
        })
    });
    Ok(if here { Fix::Merged(None) } else { Fix::Open })
}

/// Look at the fix of the task `task`. `forge` is asked only about a done
/// task no run here landed.
pub fn fix(
    kernel: &Kernel,
    board: &Board,
    forge: &dyn Forge,
    project: &Project,
    task: &str,
) -> Result<Fix, RpcError> {
    let Some(closed) = closed(kernel, board, project, task)? else {
        return Ok(Fix::Open);
    };
    let runs = kernel.read(|conn| landed(conn, &project.id, &closed.task))?;
    for run in &runs {
        let Some((base, number)) = into(run) else {
            continue;
        };
        let milestone = base.strip_prefix(&runner::milestone::branch(""));
        match milestone {
            None => return Ok(Fix::Merged(number)),
            Some(m) => {
                let fix = milestone_in(kernel, project, m, run.landed.as_deref())?;
                if fix != Fix::Open {
                    return Ok(fix);
                }
            }
        }
    }
    if runs.iter().any(|r| into(r).is_some()) {
        // Into its milestone's branch, which is not in yet.
        return Ok(Fix::Open);
    }
    let through_milestone = closed.milestone.is_some()
        && RunnerConfig::read(Path::new(&project.path))?.milestone_prs == MilestonePrs::Branch;
    let number = match closed.milestone {
        Some((_, theirs)) if through_milestone => theirs,
        _ => closed.pull,
    };
    let Some(number) = number else {
        return Ok(Fix::Open);
    };
    Ok(match forge.get(kernel, &project.id, number) {
        Ok(p) if p.merged => Fix::Merged(Some(number)),
        Ok(_) | Err(_) => Fix::Asked,
    })
}
