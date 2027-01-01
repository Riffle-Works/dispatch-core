//! The other end: open a parcel, and go on with its run here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::json;

use super::place::{Here, same};
use super::{Manifest, Place, Source, file, folder, os_words, pack, talk, trust};
use crate::agents;
use crate::config::RunnerConfig;
use crate::git::{git, git_ok};
use crate::model::{Mode, Run, RunState, Step, advance};
use crate::runtime::{RunEvent, Runner};
use crate::start::{project, task, terminals_blocking};
use crate::store::{self, Spec};
use crate::worktree::{self, Worktree, Worktrees};

/// Where a parcel's commits are named while they move.
pub const REFS: &str = "refs/dispatch/parcel";

/// How a parcel is opened.
#[derive(Debug, Default)]
pub struct How {
    /// The project here, when the person named it.
    pub project: Option<String>,
    /// Leave the conversation: a new agent picks the work up.
    pub fresh: bool,
    pub mode: Option<Mode>,
    /// It came over a link between the person's own machines, not as a file
    /// anyone could have made.
    pub linked: bool,
}

/// The project here that is `source`. When there is none it is made from its
/// repo, if one of the person's own machines says so (`linked`).
pub fn project_here(
    runner: &Runner,
    kernel: &Kernel,
    source: &Source,
    been: &[Place],
    linked: bool,
) -> Result<String, RpcError> {
    let listed = runner.op(kernel, "project.list", json!({}))?;
    let words = |v: &serde_json::Value| v.as_str().map(str::to_owned);
    let all: Vec<Here> = listed["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let repo = PathBuf::from(p["path"].as_str().unwrap_or_default());
            Here {
                id: words(&p["id"]).unwrap_or_default(),
                home: words(&p["home"]["project"]),
                origin: pack::origin(&repo),
                subdir: worktree::prefix(&repo),
            }
        })
        .collect();
    if let Some(here) = same(&all, source, been) {
        return Ok(here.id.clone());
    }
    let add = "Add its folder (`dispatch-core project add <folder>`), then try again.";
    let Some(url) = &source.origin else {
        return Err(RpcError::not_found(format!("`{}` is not here", source.name)).hint(add));
    };
    if !linked {
        return Err(trust::not_here(source, url));
    }
    let cloned = runner
        .op(
            kernel,
            "cloud.clone",
            json!({ "url": url, "name": source.name }),
        )
        .map_err(|e| {
            RpcError::new(
                e.kind,
                format!("`{}` is not here: {}", source.name, e.message),
            )
            .hint(add)
        })?;
    let root = PathBuf::from(cloned["path"].as_str().unwrap_or_default());
    let path = trust::inside(&root, source.subdir.as_deref())?;
    let params = json!({ "path": path, "name": source.name });
    let added = runner.op(kernel, "project.add", params)?;
    Ok(words(&added["id"]).unwrap_or_default())
}

/// The run's task here: the same one, when this board has it, else a new one
/// with its words.
fn task_here(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    m: &Manifest,
) -> Result<String, RpcError> {
    let listed = runner.op(kernel, "project.list", json!({}))?;
    let shared = listed["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|p| {
            p["id"] == project
                && [&p["id"], &p["home"]["project"]].iter().any(|id| {
                    id.as_str()
                        .is_some_and(|id| m.source.ids.iter().any(|s| s == id))
                })
        });
    let known = m.been.iter().find(|b| b.project == project);
    let id = known
        .map(|b| b.task.clone())
        .or_else(|| shared.then(|| m.run.task.clone()));
    if let Some(id) = id
        && task(runner, kernel, project, &id).is_ok()
    {
        return Ok(id);
    }
    let made = runner.op(
        kernel,
        "task.create",
        json!({ "project": project, "title": m.task.title, "body": m.task.body,
                "priority": m.task.priority, "writes": m.run.writes }),
    )?;
    Ok(made["task"]["id"].as_str().unwrap_or_default().to_owned())
}

/// Free `branch` for the run's worktree, when it is here from before: a
/// worktree it is out in lets go of it, with every file left as it is.
/// `Err` when it holds commits the parcel lacks.
fn free_branch(repo: &Path, branch: &str, head: &str) -> Result<(), RpcError> {
    let full = format!("refs/heads/{branch}");
    if !git_ok(repo, &["rev-parse", "--verify", "-q", &full]) {
        return Ok(());
    }
    if !git_ok(repo, &["merge-base", "--is-ancestor", &full, head]) {
        return Err(RpcError::conflict(format!(
            "`{branch}` is here with commits the run does not have"
        ))
        .hint("Rename or delete that branch, then try again."));
    }
    let listed = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut at = "";
    for line in listed.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            at = path;
        } else if line.strip_prefix("branch ") == Some(&full) && Path::new(at).is_dir() {
            git(Path::new(at), &["checkout", "-q", "--detach"])?;
        }
    }
    git(repo, &["worktree", "prune"])?;
    git(repo, &["branch", "-q", "-D", branch]).map(|_| ())
}

/// The run's base branch, when it is here, else the one the project is on.
fn base_here(repo: &Path, was: &Worktree) -> Result<String, RpcError> {
    let known = |name: &str| git_ok(repo, &["rev-parse", "--verify", "-q", name]);
    if known(&format!("refs/heads/{}", was.base))
        || known(&format!("refs/remotes/origin/{}", was.base))
    {
        return Ok(was.base.clone());
    }
    worktree::base_branch(repo)
}

/// Check the run out here: its branch at its commit, and what it had not
/// committed on top, uncommitted again.
fn check_out(
    repo: &Path,
    trees: &Worktrees,
    m: &Manifest,
    id: &str,
    bundle: &Path,
    how: &How,
) -> Result<Worktree, RpcError> {
    let was = &m.run.worktree;
    if !how.linked {
        trust::branch(&was.branch)?;
    }
    if !talk::id_ok(&m.run.id)
        || was.branch.starts_with('-')
        || !git_ok(repo, &["check-ref-format", "--branch", &was.branch])
    {
        return Err(RpcError::invalid_params("its branch has no name git takes"));
    }
    // What both ends have through `origin` is not in the parcel.
    let fetched = git(repo, &["fetch", "-q", "origin"]);
    let top = format!("{REFS}/{id}");
    let shown = bundle.to_string_lossy().into_owned();
    git(
        repo,
        &[
            "fetch",
            "-q",
            "--no-tags",
            &shown,
            &format!("{REFS}/{}:{top}", m.run.id),
        ],
    )
    .map_err(|e| {
        let why = fetched.as_ref().err().map_or(&e.message, |f| &f.message);
        RpcError::conflict(format!(
            "this copy of the repo lacks commits the run is on: {why}"
        ))
        .hint("Get this copy up to date with its origin, then try again.")
    })?;
    let made: Result<(String, String, String), RpcError> = (|| {
        let snap = git(repo, &["rev-parse", &top])?;
        let head = git(repo, &["rev-parse", &format!("{snap}^")])?;
        if (&head, &snap) != (&m.head, &m.snap) {
            return Err(RpcError::invalid_params(
                "its commits are not the ones it names",
            ));
        }
        let base = base_here(repo, was)?;
        let base_sha = if how.linked {
            trust::base(repo, &was.base_sha)?;
            was.base_sha.clone()
        } else {
            let start = trust::start_of(repo, &base, &head)?;
            trust::settings(repo, &head, &snap, how)?;
            start
        };
        free_branch(repo, &was.branch, &head)?;
        std::fs::create_dir_all(&trees.root)
            .map_err(|e| RpcError::internal(format!("create {}: {e}", trees.root.display())))?;
        let path = trees.root.join(id).to_string_lossy().into_owned();
        git(
            repo,
            &["worktree", "add", "-q", "-b", &was.branch, &path, &head],
        )?;
        let at = Path::new(&path);
        git(at, &["read-tree", "-m", "-u", &head, &snap])?;
        git(at, &["read-tree", &head])?;
        let _ = git(at, &["update-index", "-q", "--refresh"]);
        Ok((path, base, base_sha))
    })();
    git_ok(repo, &["update-ref", "-d", &top]);
    let (path, base, base_sha) = made?;
    Ok(Worktree {
        path,
        branch: was.branch.clone(),
        base,
        base_sha,
        upstream: None,
        subdir: worktree::prefix(repo),
    })
}

/// What the agent is told when it goes on here.
pub fn prompt(from_os: &str, was: &str, now: &str, talked: bool, new_id: Option<&str>) -> String {
    let (from, to) = (os_words(from_os), os_words(std::env::consts::OS));
    let before = if talked {
        format!("Every path under `{was}` you used before is under `{now}` now.")
    } else {
        "Another agent worked on this task before you, and its conversation is not here.".into()
    };
    let renamed = new_id.map_or_else(String::new, |id| {
        format!(
            " Your task's id here is `{id}`: use no id, of a task, run or project, from before."
        )
    });
    format!(
        "# Moved\n\nThis run was moved from {from} to {to}. Your worktree is `{now}`. {before} Its \
         commits and uncommitted changes came along. What git ignores did not: installed \
         packages, build output, `.env` files. Processes you had started are gone, and a \
         question you were waiting on has to be asked again.{renamed}\n\nLook at `git status` and \
         `git log` first, then go on where the work was left and finish the task.\n"
    )
}

/// The run as it starts here, before anything has happened to it.
fn arrived(m: &Manifest, id: &str, project: &str, task: &str, wt: &Worktree, mode: Mode) -> Run {
    let mut run = m.run.clone();
    let rests = run.state.is_resting();
    id.clone_into(&mut run.id);
    project.clone_into(&mut run.project);
    task.clone_into(&mut run.task);
    run.worktree = wt.clone();
    run.mode = mode;
    if !rests {
        run.state = RunState::Interrupted;
        run.reason = None;
    }
    run.phase = None;
    run.session = None;
    run.pending = None;
    run.merging = None;
    run.failure = None;
    run.preview = None;
    run.machine = None;
    run.unreachable_since_ms = None;
    run.launched_at_ms = None;
    run.shots.clear();
    run.asked.clear();
    run.waiting_on.clear();
    if let Some(c) = &mut run.completion {
        c.moved();
    }
    // Given on the other computer, for what its tools reach there.
    run.approved_tools.clear();
    run.updated_at_ms = kernel::now_ms();
    run
}

/// Open the parcel `bytes` and go on with its run.
pub fn unpack(
    runner: &Runner,
    kernel: &Kernel,
    bytes: &[u8],
    how: &How,
) -> Result<(Run, Vec<String>), RpcError> {
    let (m, parts) = file::read(bytes)?;
    let mut notes = Vec::new();
    let key = match &how.project {
        Some(key) => project(runner, kernel, key)?.id,
        None => project_here(runner, kernel, &m.source, &m.been, how.linked)?,
    };
    let at = project(runner, kernel, &key)?;
    let repo = Path::new(&at.path);
    let config = RunnerConfig::read(repo)?;
    let program = config.programs.get(&m.run.agent).map(String::as_str);
    let agent = agents::resolve(&m.run.agent, program)?;
    let (mode, asks_now) = trust::mode(m.run.mode, how, &agent)?;
    if asks_now {
        notes.push("it asks before it acts here (`--mode bypassPermissions` if not)".into());
    }
    agents::check_mode(&agent, mode)?;
    crate::start::login_session()?;
    let trees = runner.run_worktrees(kernel);
    let used: u64 = std::iter::once(&trees.root)
        .chain(&trees.elsewhere)
        .map(|p| worktree::dir_size(p).0)
        .sum();
    worktree::check_budget(used, config.worktree_budget)?;

    let id = format!("r-{}", kernel::random_hex(4));
    let bundle = folder(runner)?.join(format!("{id}.bundle"));
    let packed = parts
        .get(file::BUNDLE)
        .ok_or_else(|| RpcError::invalid_params("the run file holds no commits"))?;
    std::fs::write(&bundle, packed)
        .map_err(|e| RpcError::internal(format!("write {}: {e}", bundle.display())))?;
    let wt = terminals_blocking(|| check_out(repo, &trees, &m, &id, &bundle, how));
    let _ = std::fs::remove_file(&bundle);
    let wt = wt?;
    let done = settle(
        runner, kernel, &m, &parts, how, &id, &at.id, &wt, mode, &agent,
    );
    match done {
        Ok(run) => Ok((run, notes)),
        Err(e) => {
            // Nothing of it stays here: the parcel can be opened again.
            let _ = Worktrees::remove(repo, &wt, false);
            Err(e)
        }
    }
}

/// Everything after the checkout: the task, the record, the conversation,
/// and the agent going on.
#[allow(clippy::too_many_arguments)]
fn settle(
    runner: &Runner,
    kernel: &Kernel,
    m: &Manifest,
    parts: &BTreeMap<String, Vec<u8>>,
    how: &How,
    id: &str,
    project: &str,
    wt: &Worktree,
    mode: Mode,
    agent: &agents::Agent,
) -> Result<Run, RpcError> {
    let task_id = task_here(runner, kernel, project, m)?;
    let mut run = arrived(m, id, project, &task_id, wt, mode);
    // As its name has it here: the record's own word could be another's.
    run.adapter = agent.adapter;
    let rested = run.state.is_resting();
    if !how.linked {
        trust::forget(&mut run);
    }
    let held = task(runner, kernel, project, &task_id)?;
    let talked = match (&run.agent_session, how.fresh) {
        (Some(session), false) => talk::root().is_some_and(|root| {
            talk::put(&root, parts, session, &m.run.worktree.dir(), &wt.dir()).unwrap_or(false)
        }),
        _ => false,
    };
    if !talked {
        run.agent_session = None;
    }
    let mut been = m.been.clone();
    been.retain(|b| b.project != project);
    let spec = Spec {
        program: agent.program.clone(),
        template: agent.template.clone(),
        prompt: crate::start::opening(
            runner,
            kernel,
            project,
            &held,
            agent.adapter.abilities().gates,
            run.context.clone(),
            run.context_from,
        ),
        env: crate::cleanup::cache::env(Path::new(&wt.path)),
        been,
        ..Spec::default()
    };
    runner
        .op(
            kernel,
            "task.claim",
            json!({ "project": project, "id": task_id, "holder": id, "writes": run.writes }),
        )
        .map_err(|e| {
            RpcError::new(
                ErrorKind::Conflict,
                format!("its task is taken: {}", e.message),
            )
        })?;
    let from = format!("moved here from {}", os_words(&m.os));
    kernel.write(|w| {
        store::insert(w.conn(), &run, &spec)?;
        for entry in &m.log {
            store::add_entry(w.conn(), id, None, entry.clone())?;
        }
        w.emit("run.started", &RunEvent { run: run.clone() })?;
        runner.log_in(w, id, None, "system", &from, None)
    })?;
    if rested {
        runner.poke();
        return Ok(run);
    }
    let roles = &RunnerConfig::read(Path::new(
        &crate::start::project(runner, kernel, project)?.path,
    ))?
    .statuses
    .roles;
    let _ = runner.op(
        kernel,
        "task.set",
        json!({ "project": project, "id": task_id, "status": roles.dispatched }),
    );
    let renamed = (task_id != m.run.task).then_some(task_id.as_str());
    let told = prompt(&m.os, &m.run.worktree.dir(), &wt.dir(), talked, renamed);
    crate::pipeline::set_resume_prompt(kernel, &run, &told)?;
    let (run, ()) = runner.update(kernel, id, |r| {
        let (state, action) = advance(r, &Step::Retried);
        r.state = state;
        r.pending = Some(action);
        Ok(())
    })?;
    runner.poke();
    Ok(run)
}
