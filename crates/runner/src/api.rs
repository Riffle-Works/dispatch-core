//! The `run.*` methods people and the app call, and the run events.

use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, Tier, Transport, event, method, snapshot};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::brief::RunBrief;
use crate::model::{Action, Run, RunState};
use crate::runtime::{EntryEvent, RunEvent, Runner};
use crate::start::{StartParams, start};
use crate::store::{self, Entry};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// Include runs that are over (landed, closed, failed, stopped).
    #[serde(default)]
    all: bool,
    /// Only this project's runs: its id, name or folder.
    project: Option<String>,
    /// Your other machines' runs too, each with its `machine`. A machine
    /// out of reach is named in `unreachable`, its runs as last seen.
    #[serde(default)]
    everywhere: bool,
    /// Answer with `briefs` in place of `runs`: each run's id, project,
    /// task, agent, state, reason, pull request, check results, security
    /// severities and last change. This machine's runs only.
    #[serde(default)]
    brief: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct RunList {
    runs: Vec<Run>,
    /// With `everywhere`: the machines that could not be asked, and since when.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unreachable: Vec<crate::elsewhere::Unreachable>,
    /// With `brief`: the runs, oldest first, and `runs` is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    briefs: Option<Vec<RunBrief>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunParams {
    /// The run's id.
    run: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LogParams {
    /// The run's id.
    run: String,
    /// Only entries after this one (default: from the start).
    after: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Log {
    /// The log so far, oldest first. New entries follow as `run.entry`
    /// notifications.
    entries: Vec<Entry>,
}

const LOG_DOC: &str = "\
Follow a run's log: every entry so far, then each new one as it comes.

Answers with the entries so far, then sends `run.entry` notifications \
`{run, entry}` on this connection, in order, until you disconnect. Needs a \
connection that can stream (the socket, `connect`, a WebSocket).";

pub(crate) fn line(r: &Value) -> String {
    format!(
        "{}  {}  {}  {} on {}  ${:.2}, {} turns{}",
        r["id"].as_str().unwrap_or("?"),
        r["state"].as_str().unwrap_or("?"),
        r["task"].as_str().unwrap_or("?"),
        r["agent"].as_str().unwrap_or("?"),
        r["worktree"]["branch"].as_str().unwrap_or("?"),
        r["costUsd"].as_f64().unwrap_or(0.0),
        r["turns"],
        r["reason"]
            .as_str()
            .map(|why| format!("  ({why})"))
            .unwrap_or_default()
    )
}

/// `run.start`'s answer: the run, and what its project lacks.
#[derive(Debug, Serialize, JsonSchema)]
struct Started {
    #[serde(flatten)]
    run: Run,
    /// Set on a project's first run when it has no `.dispatch/config.yml`:
    /// what that leaves out, and a config to start from.
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    /// With `wait`: the run's outcome once it settled.
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<crate::outcome::Outcome>,
}

/// The missing-config notice, on the first run of its project only.
fn first_without_config(
    runner: &Runner,
    kernel: &kernel::Kernel,
    run: &Run,
) -> Result<Option<String>, RpcError> {
    let earlier = kernel
        .read(store::list)?
        .iter()
        .any(|other| other.project == run.project && other.id != run.id);
    if earlier {
        return Ok(None);
    }
    let project = crate::start::project(runner, kernel, &run.project)?;
    Ok(crate::config::missing_notice(std::path::Path::new(
        &project.path,
    )))
}

fn render_started(v: &Value) -> String {
    let mut out = line(v);
    if let Some(notice) = v["notice"].as_str() {
        out = format!("{out}\n\n{notice}");
    }
    if let Some(text) = crate::outcome_api::rendered(&v["outcome"]) {
        out = format!("{out}\n\n{text}");
    }
    out
}

fn render_list(v: &Value) -> String {
    let mut lines: Vec<String> = v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| match r["machine"].as_str() {
            Some(m) if r["unreachableSinceMs"].is_i64() => {
                format!("{}  (on {m}, as last seen)", line(r))
            }
            Some(m) => format!("{}  (on {m})", line(r)),
            None => line(r),
        })
        .collect();
    let briefs = v["briefs"].as_array().into_iter().flatten();
    lines.extend(briefs.map(crate::brief::line));
    if lines.is_empty() {
        lines.push("No runs.".into());
    }
    for away in v["unreachable"].as_array().into_iter().flatten() {
        lines.push(format!(
            "{} is unreachable: {}",
            away["machine"].as_str().unwrap_or("?"),
            away["error"].as_str().unwrap_or("")
        ));
    }
    lines.join("\n")
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    register_events(table);
    register_methods(table, runner);
    register_follow(table, runner);
    crate::person::register(table, runner);
    crate::outcome_api::register(table, runner);
}

fn register_events(table: &mut MethodTable) {
    table.add_migrations(store::MIGRATIONS);
    table.add_migrations(crate::person::MIGRATIONS);
    table.add_migrations(crate::mailed::MIGRATIONS);
    table.add_migrations(crate::milestone::MIGRATIONS);
    table.add_event(event::<RunEvent>(
        "run.started",
        "A task was dispatched: a run started.",
        "Append `run` to `runs`.",
    ));
    table.add_event(event::<RunEvent>(
        "run.changed",
        "A run moved on: its state, phase, usage or session changed.",
        "Replace the run whose `id` matches with `run`.",
    ));
    table.add_event(event::<EntryEvent>(
        "run.entry",
        "A line was added to a run's log.",
        "Nothing to apply to `runs`; follow a log with `run.log`.",
    ));
    table.add_event(event::<crate::security_pass::SecurityEvent>(
        "run.security",
        "A run's security pass finished: what it found on which commit. High findings put \
         the run in Needs you; none blocks a merge.",
        "Replace `security` on the run whose `id` is `run`.",
    ));
    table.add_snapshot(snapshot("runs", store::list));
}

/// `run.list`'s answer.
fn list(runner: &Runner, ctx: &Ctx<'_>, p: &ListParams) -> Result<RunList, RpcError> {
    let project = match &p.project {
        // A folder is matched as registered: absolute, links resolved.
        Some(key) => {
            let key = terminals::platform::canonical(key)
                .map_or_else(|_| key.clone(), |p| p.to_string_lossy().into_owned());
            Some(crate::start::project(runner, ctx.kernel, &key)?)
        }
        None => None,
    };
    let wanted = |state: RunState, of: &str| {
        (p.all || !state.is_over()) && project.as_ref().is_none_or(|pr| of == pr.id)
    };
    if p.brief {
        if p.everywhere {
            return Err(RpcError::invalid_params(
                "`brief` lists this machine's runs: leave out `everywhere`",
            ));
        }
        let mut briefs = ctx.kernel.read(crate::brief::list)?;
        briefs.retain(|run| wanted(run.state, &run.project));
        return Ok(RunList {
            runs: Vec::new(),
            unreachable: Vec::new(),
            briefs: Some(briefs),
        });
    }
    let mut runs = ctx.kernel.read(store::list)?;
    runs.retain(|run| wanted(run.state, &run.project));
    let mut unreachable = Vec::new();
    // Other machines answer the operator: a session or phone asks this core only.
    if p.everywhere && ctx.caller.tier != Tier::Operator {
        return Err(RpcError::new(
            ErrorKind::Forbidden,
            "`everywhere` needs the operator",
        ));
    }
    if p.everywhere {
        let name = project.as_ref().map(|pr| pr.name.as_str());
        let (theirs, away) = crate::elsewhere::gather(runner, ctx.kernel, p.all, name)?;
        runs.extend(theirs);
        unreachable = away;
    }
    Ok(RunList {
        runs,
        unreachable,
        briefs: None,
    })
}

fn register_methods(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.start",
            "Dispatch a task: start its agent in a worktree, in a held terminal.\n\n\
             Claims the task for the run, then carries it through approval and the \
             project's checks to a pull request on GitHub, which lands the task once it \
             merges.",
            move |ctx, p: StartParams| {
                if p.context_from.is_some() && ctx.caller.transport != Transport::InProcess {
                    return Err(RpcError::invalid_params("unknown field `contextFrom`"));
                }
                if let Some(machine) = p.on.clone().filter(|m| !m.is_empty()) {
                    let run = crate::start_on::start(&r, ctx, &p, &machine)?;
                    let (notice, outcome) = (None, None);
                    return Ok(Started {
                        run,
                        notice,
                        outcome,
                    });
                }
                let wait = p.wait;
                let run = start(&r, ctx.kernel, p)?;
                let notice = first_without_config(&r, ctx.kernel, &run)?;
                let outcome = if wait {
                    let o = crate::outcome_api::settle(&r, ctx.kernel, &run.id, None)?;
                    Some(o)
                } else {
                    None
                };
                Ok(Started {
                    run,
                    notice,
                    outcome,
                })
            },
        )
        .positional(&["task"])
        .cli_fills(&["project"])
        .render(render_started),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.list",
            "List runs: live ones unless --all, of every project unless --project.",
            move |ctx, p: ListParams| list(&r, ctx, &p),
        )
        .reads()
        .access(Access::Session)
        .render(render_list),
    );
    table.add(
        method("run.get", "Show one run.", |ctx, p: RunParams| {
            ctx.kernel.read(|c| store::find(c, &p.run))
        })
        .positional(&["run"])
        .access(Access::Session)
        .render(line),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.stop",
            "Stop a run: end its agent and free its task. Its worktree stays.",
            move |ctx, p: RunParams| stop(&r, ctx.kernel, &p.run),
        )
        .positional(&["run"])
        .render(line),
    );
    crate::land_api::register(table, runner);
    crate::findings_api::register(table, runner);
}

/// `run.log`: the log so far, then each new entry.
fn register_follow(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method("run.log", LOG_DOC, move |ctx, p: LogParams| {
            let slot = ctx.stream.ok_or_else(|| {
                RpcError::new(ErrorKind::Unavailable, "this transport cannot stream")
            })?;
            let rx = r.entries.subscribe();
            let after = p.after.unwrap_or(0);
            let local = ctx.kernel.read(|c| store::get(c, &p.run))?;
            if local.is_none()
                && let Some(remote) = r.remote()
                && let Some((mut entries, next)) = remote.read(&p.run, 0)?
            {
                entries.retain(|e| e.n > after);
                let last = entries.last().map_or(after, |e| e.n);
                slot.spawn(crate::follow::remote(remote, p.run, last, next));
                return Ok(Log { entries });
            }
            let entries = ctx.kernel.read(|c| {
                store::find(c, &p.run)?;
                store::entries(c, &p.run, after)
            })?;
            let last = entries.last().map_or(after, |e| e.n);
            slot.spawn(crate::follow::task(r.clone(), p.run, last, rx));
            Ok(Log { entries })
        })
        .positional(&["run"])
        .access(Access::Session),
    );
}

/// End a run's agent and free its task: `run.stop`, the app's stop button.
pub fn stop(runner: &Runner, kernel: &kernel::Kernel, id: &str) -> Result<Run, RpcError> {
    let before = kernel.read(|c| store::find(c, id))?;
    if before.state.is_over() {
        return Ok(before);
    }
    end(runner, kernel, id, "stopped by a person", |_| true)
}

/// Stop a run with `why`, when `may` allows its state as stored at that
/// moment: its claim is released and its agent's terminal closed.
pub(crate) fn end(
    runner: &Runner,
    kernel: &kernel::Kernel,
    id: &str,
    why: &str,
    may: impl FnOnce(RunState) -> bool,
) -> Result<Run, RpcError> {
    let (run, session) = runner.update(kernel, id, |r| {
        if r.state.is_over() || !may(r.state) {
            return Err(RpcError::new(
                ErrorKind::Conflict,
                format!("run {id} is {:?} and was left as it is", r.state),
            ));
        }
        r.state = RunState::Stopped;
        r.phase = None;
        r.reason = Some(why.to_owned());
        r.pending = Some(Action::Release {
            why: why.to_owned(),
        });
        Ok(r.session.clone())
    })?;
    if let Some(session) = session {
        let _ = runner.terminals.kill(kernel, &session);
    }
    runner.poke();
    Ok(run)
}
