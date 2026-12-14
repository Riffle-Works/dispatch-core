//! Which worktrees a clean looks at: every linked worktree of every project
//! on this machine, each marked as a run's (inside the core's worktree
//! folder) or the project's, and for a run's, where its run stands.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::rules::{Origin, RunNow};
use super::scan::{Found, list};
use crate::config::RunnerConfig;
use crate::model::{Run, RunState};
use crate::runtime::Runner;
use crate::store;

/// One worktree a clean may act on.
#[derive(Debug, Clone)]
pub struct Target {
    pub found: Found,
    pub origin: Origin,
    /// For a run's worktree: the run's id (empty when no run knows it) and
    /// where it stands.
    pub run: Option<(String, RunNow)>,
}

/// A path with its links resolved, so git's paths and ours compare.
fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Mark each found worktree: under `runs_root` it is a run's, and `runs`
/// (by real path) says which and where it stands.
pub fn classify(
    found: Vec<Found>,
    runs_root: &Path,
    runs: &BTreeMap<PathBuf, (String, RunNow)>,
) -> Vec<Target> {
    let root = real(runs_root);
    found
        .into_iter()
        .map(|f| {
            let path = real(&f.path);
            if path.starts_with(&root) {
                let run = runs
                    .get(&path)
                    .cloned()
                    .unwrap_or((String::new(), RunNow::Unknown));
                Target {
                    found: f,
                    origin: Origin::Run,
                    run: Some(run),
                }
            } else {
                Target {
                    found: f,
                    origin: Origin::Project,
                    run: None,
                }
            }
        })
        .collect()
}

/// Where a run stands, for cleaning: `task_done` says whether its task is
/// done or cancelled.
pub fn run_now(run: &Run, task_done: impl FnOnce() -> bool) -> RunNow {
    match run.state {
        RunState::Landed | RunState::Closed => RunNow::Ended,
        RunState::Failed | RunState::Stopped => {
            if task_done() {
                RunNow::TaskDone
            } else {
                RunNow::Over
            }
        }
        s if s.is_resting() => {
            if task_done() {
                RunNow::Resting
            } else {
                RunNow::Live
            }
        }
        _ => RunNow::Live,
    }
}

/// Every linked worktree of every project whose home is this machine.
pub fn gather(runner: &Runner, kernel: &Kernel) -> Result<Vec<Target>, RpcError> {
    let listed = runner.op(kernel, "project.list", json!({}))?;
    let projects: Vec<(String, String)> = listed["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p.get("home").is_none_or(Value::is_null))
        .filter_map(|p| Some((p["id"].as_str()?.to_owned(), p["path"].as_str()?.to_owned())))
        .collect();
    let mut runs = BTreeMap::new();
    for run in kernel.read(store::list)? {
        let path = Path::new(&run.worktree.path);
        if !path.exists() {
            continue;
        }
        let project_path = projects.iter().find(|(id, _)| *id == run.project);
        let now = run_now(&run, || task_done(runner, kernel, &run, project_path));
        runs.insert(real(path), (run.id.clone(), now));
    }
    let mut found = Vec::new();
    for (id, path) in &projects {
        found.extend(list(Path::new(path), id));
    }
    Ok(classify(found, &runner.worktrees.root, &runs))
}

/// Whether a run's task is done or cancelled, by its project's statuses.
fn task_done(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
    project: Option<&(String, String)>,
) -> bool {
    let Ok(task) = crate::start::task(runner, kernel, &run.project, &run.task) else {
        return false;
    };
    let status = task["fields"]["status"]
        .as_str()
        .or_else(|| task["status"].as_str())
        .unwrap_or_default();
    let statuses = project
        .and_then(|(_, p)| RunnerConfig::read(Path::new(p)).ok())
        .map(|c| c.statuses)
        .unwrap_or_default();
    statuses.is_done(status)
}
