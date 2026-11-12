//! The `run.*` methods people and the app call, and the run events.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, event, method, snapshot};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Action, Run, RunState, Step, advance};
use crate::runtime::{EntryEvent, RunEvent, Runner};
use crate::start::{StartParams, start};
use crate::store::{self, Entry};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// Include runs that are over (landed, failed, stopped, with a person).
    #[serde(default)]
    all: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct RunList {
    runs: Vec<Run>,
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

fn line(r: &Value) -> String {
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

fn render_list(v: &Value) -> String {
    let lines: Vec<String> = v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(line)
        .collect();
    if lines.is_empty() {
        "No runs.".into()
    } else {
        lines.join("\n")
    }
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    register_events(table);
    register_methods(table, runner);
    register_follow(table, runner);
    crate::person::register(table, runner);
}

fn register_events(table: &mut MethodTable) {
    table.add_migrations(store::MIGRATIONS);
    table.add_migrations(crate::person::MIGRATIONS);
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
    table.add_snapshot(snapshot("runs", store::list));
}

fn register_methods(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.start",
            "Dispatch a task: start its agent in a worktree, in a held terminal.\n\n\
             Claims the task for the run, then carries it through approval, review, \
             verify and, once a person merges it (or at rung 4, on its own), landing.",
            move |ctx, p: StartParams| start(&r, ctx.kernel, p),
        )
        .positional(&["task"])
        .cli_fills(&["project"])
        .render(line),
    );
    table.add(
        method(
            "run.list",
            "List runs: live ones unless --all.",
            |ctx, p: ListParams| {
                let mut runs = ctx.kernel.read(store::list)?;
                if !p.all {
                    runs.retain(|r| !r.state.is_over());
                }
                Ok(RunList { runs })
            },
        )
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
    let r = runner.clone();
    table.add(
        method(
            "run.merge",
            "Merge a reviewed, verified run: it joins the merge queue and lands.",
            move |ctx, p: RunParams| {
                let (run, ()) = r.update(ctx.kernel, &p.run, |run| {
                    let policy = crate::model::Policy {
                        fix_cap: 0,
                        auto_merge: false,
                    };
                    let (state, action) = advance(run, &Step::Approved, policy);
                    if state == run.state {
                        return Err(RpcError::new(
                            ErrorKind::Conflict,
                            format!(
                                "{} is {}, not ready to merge",
                                run.id,
                                store::text_of(
                                    &serde_json::to_value(run.state).unwrap_or_default()
                                )
                            ),
                        )
                        .hint("A run is ready once review and verify pass."));
                    }
                    run.state = state;
                    run.pending = Some(action);
                    Ok(())
                })?;
                r.poke();
                Ok(run)
            },
        )
        .positional(&["run"])
        .access(Access::Decide)
        .render(line),
    );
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

/// End a run's agent and free its task.
fn stop(runner: &Runner, kernel: &kernel::Kernel, id: &str) -> Result<Run, RpcError> {
    let before = kernel.read(|c| store::find(c, id))?;
    if before.state.is_over() {
        return Ok(before);
    }
    let why = "stopped by a person".to_owned();
    let (run, ()) = runner.update(kernel, id, |r| {
        r.state = RunState::Stopped;
        r.phase = None;
        r.reason = Some(why.clone());
        r.pending = Some(Action::Release { why: why.clone() });
        Ok(())
    })?;
    if let Some(session) = &before.session {
        let _ = runner.terminals.kill(kernel, session);
    }
    runner.poke();
    Ok(run)
}
