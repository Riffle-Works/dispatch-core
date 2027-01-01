//! `run.start`: dispatching a task. Read the task, cut a worktree, build the
//! prompt, claim the task for the run, and start the agent in a held
//! terminal.

use std::collections::BTreeMap;
use std::path::Path;

use kernel::Kernel;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agents::{self, Agent};
use crate::config::RunnerConfig;
use crate::model::{Action, Caps, ContextFrom, Mode, Phase, Run, RunState};
use crate::prompt::{PromptComment, PromptInput, PromptTask, task_prompt};
use crate::runtime::{RunEvent, Runner};
use crate::store::{self, Spec};
use crate::worktree::Worktrees;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StartParams {
    /// The project: its id, name or folder.
    pub project: String,
    /// The task to work on.
    pub task: String,
    /// `claude` (the default), `codex`, or a one-shot preset such as
    /// `gemini`.
    pub agent: Option<String>,
    /// The agent's program, instead of the one on `PATH` or in the
    /// project's config.
    pub program: Option<String>,
    /// Who answers tool calls: `manual` (the default for agents that can
    /// ask), `acceptEdits` or `bypassPermissions`.
    pub mode: Option<Mode>,
    /// Warn once the run has spent this many dollars: a notice on the task,
    /// once. The run keeps going.
    pub max_usd: Option<f64>,
    /// Warn once the run has taken this many agent turns: a notice on the
    /// task, once. The run keeps going.
    pub max_turns: Option<u32>,
    /// The model, for agents that take one.
    pub model: Option<String>,
    /// Extra environment for the agent.
    pub env: Option<BTreeMap<String, String>>,
    /// Extra instructions from the person dispatching, added to the opening
    /// prompt; they take precedence over the description where they conflict.
    pub context: Option<String>,
    /// Who gave `context`. Only in-process callers (the Overseer's actions)
    /// may set it; over any transport it is the person.
    #[serde(default)]
    #[schemars(skip)]
    pub context_from: Option<ContextFrom>,
    /// Hold the answer until the run settles (rests, ends or asks its
    /// person) and answer with its outcome too: a one-shot completion notice.
    #[serde(default)]
    pub wait: bool,
    /// Start it on another of your machines (`machine list`) once the base is
    /// pushed. A team project only: that machine joins the team and gets its
    /// copy first if needed. The run is that machine's.
    pub on: Option<String>,
}

/// The longest `context` a run starts with.
pub const MAX_CONTEXT: usize = 20_000;

/// `context` trimmed, with an empty one treated as absent; refused past
/// `MAX_CONTEXT` characters.
pub fn context(raw: Option<&str>) -> Result<Option<String>, RpcError> {
    let Some(text) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > MAX_CONTEXT {
        return Err(RpcError::invalid_params(format!(
            "`context` is longer than {MAX_CONTEXT} characters"
        )));
    }
    Ok(Some(text.to_owned()))
}

/// A project as `project.list` shows it.
#[derive(Debug, Clone)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Find a project by id, name or folder.
pub fn project(runner: &Runner, kernel: &Kernel, key: &str) -> Result<ProjectRef, RpcError> {
    let listed = runner.op(kernel, "project.list", json!({}))?;
    listed["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == key || p["name"] == key || p["path"] == key)
        .map(|p| ProjectRef {
            id: p["id"].as_str().unwrap_or_default().to_owned(),
            name: p["name"].as_str().unwrap_or_default().to_owned(),
            path: p["path"].as_str().unwrap_or_default().to_owned(),
        })
        .ok_or_else(|| {
            RpcError::not_found(format!("no project `{key}`"))
                .hint("`dispatch-core project list` shows them.")
        })
}

/// A task as `task.get` shows it.
pub fn task(runner: &Runner, kernel: &Kernel, project: &str, id: &str) -> Result<Value, RpcError> {
    runner.op(kernel, "task.get", json!({ "project": project, "id": id }))
}

pub fn text<'a>(task: &'a Value, field: &str) -> &'a str {
    task["fields"][field].as_str().unwrap_or("")
}

pub fn writes(task: &Value) -> Vec<String> {
    task["fields"]["writes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn prompt_task(task: &Value) -> PromptTask {
    PromptTask {
        id: task["id"].as_str().unwrap_or_default().to_owned(),
        title: text(task, "title").to_owned(),
        body: text(task, "body").to_owned(),
        self_review: task["fields"]["selfReview"] == true,
    }
}

/// The opening prompt for `task`, with its comments, parent milestone and
/// the dispatcher's context.
pub(crate) fn opening(
    runner: &Runner,
    kernel: &Kernel,
    project: &str,
    task: &Value,
    tools: bool,
    context: Option<String>,
    context_from: ContextFrom,
) -> String {
    let milestone = task["fields"]["parent"]
        .as_str()
        .and_then(|parent| self::task(runner, kernel, project, parent).ok())
        .map(|m| prompt_task(&m));
    let comments = task["records"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] == "comment")
        .map(|r| PromptComment {
            author: r["actor"].as_str().unwrap_or("?").to_owned(),
            created: r["atMs"].to_string(),
            body: crate::store::text_of(&r["entry"]),
        })
        .collect();
    let human = format!("human:{}", runner.sessions.reader.operator);
    task_prompt(&PromptInput {
        task: prompt_task(task),
        milestone,
        comments,
        context,
        context_from,
        dispatch_tools: tools,
        human: Some(human),
        slot_command: Some(format!(
            "{} slot run --",
            crate::prompt::shell_word(&runner.exe.to_string_lossy())
        )),
        status_command: (!tools).then(|| crate::turn_end::status_command(runner)),
        ..PromptInput::default()
    })
}

/// A run as it starts, before anything has happened to it.
fn new_run(
    id: &str,
    project: &str,
    p: &StartParams,
    agent: &Agent,
    mode: Mode,
    worktree: crate::worktree::Worktree,
    writes: Vec<String>,
) -> Run {
    let now = kernel::now_ms();
    Run {
        id: id.to_owned(),
        project: project.to_owned(),
        task: p.task.clone(),
        agent: agent.name.clone(),
        adapter: agent.adapter,
        mode,
        worktree,
        state: RunState::Starting,
        phase: None,
        round: 0,
        session: None,
        agent_session: None,
        cost_usd: 0.0,
        turns: 0,
        tokens: 0,
        caps: Caps {
            max_usd: p.max_usd,
            max_turns: p.max_turns,
        },
        writes,
        reason: None,
        failure: None,
        asked: Vec::new(),
        approved_tools: Vec::new(),
        waiting_on: Vec::new(),
        reported: false,
        completion: Some(crate::completion::Completion::default()),
        landed: None,
        landed_base: None,
        pending: None,
        merging: None,
        pr: None,
        checks: Vec::new(),
        check_retried: None,
        review_asked: false,
        security: None,
        verdict: None,
        findings: Vec::new(),
        gated_heads: Vec::new(),
        usage: crate::model::Usages::default(),
        model: p.model.clone(),
        context: p.context.clone(),
        context_from: p.context_from.unwrap_or_default(),
        preview: None,
        shots: Vec::new(),
        created_at_ms: now,
        launched_at_ms: None,
        machine: None,
        unreachable_since_ms: None,
        updated_at_ms: now,
    }
}

/// Refuse to start agents from a core that has lost the person's login
/// session: it can't resolve their user or read the Keychain, so every agent
/// fails "Not logged in" a turn in.
pub fn login_session() -> Result<(), RpcError> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let name = std::process::Command::new("/usr/bin/id")
        .arg("-un")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if names_a_user(&name) {
        return Ok(());
    }
    Err(RpcError::new(
        kernel::rpc::ErrorKind::Unavailable,
        "this core was started outside your login session, so agents can't sign in",
    )
    .hint("Stop it with `dispatch-core core stop`, then open the Dispatch app to start it again."))
}

/// Whether `id -un` printed a user name; it prints the bare uid when the
/// user can't be looked up.
fn names_a_user(out: &str) -> bool {
    let out = out.trim();
    !out.is_empty() && !out.chars().all(|c| c.is_ascii_digit())
}

/// Dispatch a task: everything up to the agent starting.
pub fn start(runner: &Runner, kernel: &Kernel, mut p: StartParams) -> Result<Run, RpcError> {
    p.context = context(p.context.as_deref())?;
    let project = project(runner, kernel, &p.project)?;
    let config = RunnerConfig::read(Path::new(&project.path))?;
    let task = task(runner, kernel, &project.id, &p.task)?;
    let name = p.agent.as_deref().unwrap_or("claude");
    let configured = config.programs.get(name).map(String::as_str);
    let agent: Agent = agents::resolve(name, p.program.as_deref().or(configured))?;
    let mode = p.mode.unwrap_or_else(|| agent.adapter.default_mode());
    agents::check_mode(&agent, mode)?;
    login_session()?;
    let id = format!("r-{}", kernel::random_hex(4));
    let prompt = opening(
        runner,
        kernel,
        &project.id,
        &task,
        agent.adapter.abilities().gates,
        p.context.clone(),
        p.context_from.unwrap_or_default(),
    );
    // A milestone's tasks work on its branch, unless its pull requests go
    // straight to the default branch.
    let milestone = crate::milestone::parent_milestone(runner, kernel, &project.id, &task)
        .filter(|_| config.milestone_prs == crate::config::MilestonePrs::Branch);
    let worktree = terminals_blocking(|| {
        let repo = Path::new(&project.path);
        let base = milestone
            .as_deref()
            .map(|m| crate::milestone::ensure_branch(repo, m, &config.remote))
            .transpose()?;
        runner.run_worktrees(kernel).create_on(
            repo,
            &p.task,
            &id,
            config.worktree_budget,
            base.as_deref(),
        )
    })?;
    let run = new_run(
        &id,
        &project.id,
        &p,
        &agent,
        mode,
        worktree.clone(),
        writes(&task),
    );
    let spec = Spec {
        program: agent.program.clone(),
        prompt,
        env: {
            let mut env = crate::cleanup::cache::env(Path::new(&worktree.path));
            env.extend(p.env.unwrap_or_default());
            env
        },
        template: agent.template.clone(),
        current: String::new(),
        retried_at_reset: false,
        agent_pid: None,
        agent_parent: None,
        agent_spawned_ms: None,
        agent_boot_s: None,
        restarted: false,
        been: Vec::new(),
    };
    let claim = runner.op(
        kernel,
        "task.claim",
        json!({ "project": project.id, "id": p.task, "holder": id, "writes": writes(&task) }),
    );
    if let Err(err) = claim {
        let _ = Worktrees::remove(Path::new(&project.path), &worktree, false);
        return Err(err);
    }
    kernel.write(|w| {
        store::insert(w.conn(), &run, &spec)?;
        w.emit("run.started", &RunEvent { run: run.clone() })?;
        runner.log_in(
            w,
            &id,
            None,
            "system",
            &format!(
                "dispatched {} to {} on {}",
                p.task, agent.name, worktree.branch
            ),
            None,
        )?;
        let stale = worktree.upstream.as_ref();
        if let Some(notice) = stale.and_then(|u| u.notice(&worktree.base)) {
            runner.log_in(w, &id, None, "system", &notice, None)?;
        }
        Ok(())
    })?;
    let dispatched = config.statuses.roles.dispatched.clone();
    let _ = runner.op(
        kernel,
        "task.set",
        json!({ "project": project.id, "id": p.task, "status": dispatched }),
    );
    first_turn(runner, kernel, &id)
}

/// Start a new run's agent, unless a busy machine holds it (it waits,
/// pending). It stays `starting` until its agent first says something
/// (`run.report`); one that never does is flagged by `stalled`.
fn first_turn(runner: &Runner, kernel: &Kernel, id: &str) -> Result<Run, RpcError> {
    if let Some(why) = runner.check_slots.busy(kernel::now_ms()) {
        return crate::room::hold_start(runner, kernel, id, &why);
    }
    match runner.start_phase(kernel, id, Phase::Work) {
        Ok(run) => Ok(run),
        Err(err) => {
            let reason = format!("its terminal did not start: {}", err.message);
            let _ = runner.update(kernel, id, |r| {
                // Stopped as it started: that is how it ended.
                if !r.state.is_over() {
                    r.state = RunState::Failed;
                    r.reason = Some(reason.clone());
                    // Its task goes back, for another run to take.
                    r.pending = Some(Action::Release {
                        why: reason.clone(),
                    });
                }
                Ok(())
            });
            runner.poke();
            Err(err)
        }
    }
}

/// Run blocking work (git) off the core's async workers.
pub fn terminals_blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

#[cfg(test)]
mod login_tests {
    use super::names_a_user;

    #[test]
    fn a_bare_uid_means_the_user_was_not_found() {
        assert!(names_a_user("wyat\n"));
        assert!(!names_a_user("501\n"));
        assert!(!names_a_user(""));
    }
}
