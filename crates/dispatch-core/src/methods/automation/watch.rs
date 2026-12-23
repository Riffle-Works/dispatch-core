//! The automations' share of the Overseer's worker: each tick settles
//! firings whose turn is over, fires the schedules that came round, and
//! reads the core's new events for task, pull request and Slack triggers.
//!
//! A pull request's firing is held to its run's task, as a task's firing
//! is to that task.
//!
//! Only projects whose home is this core fire, so two machines sharing a
//! project never both act on one event. Nothing fires while this core's
//! Overseer is off: what happens then is passed over, not saved up.

use std::collections::BTreeMap;

use home::automations::{self, Happened, Trigger};
use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::decide::{Lookups, read_event};
use super::fire::{Fire, fire, settle};
use super::store;
use crate::methods::overseer::automate;
use crate::methods::overseer::live::Live;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

/// Events read per tick.
const EVENTS_PER_TICK: i64 = 500;

/// One tick. Errors are logged; the next tick tries again.
pub fn tick(kernel: &Kernel, board: &Board, live: &Live) {
    for step in [
        settle(kernel),
        schedules(kernel, board, live),
        events(kernel, board, live),
    ] {
        if let Err(err) = step {
            crate::server::log(&format!("automations: {}", err.message));
        }
    }
}

/// The enabled automations of each project homed here.
fn enabled(kernel: &Kernel, board: &Board) -> Result<Vec<(Project, String, Value)>, RpcError> {
    kernel.read(|conn| {
        let mut out = Vec::new();
        for p in project::all(conn)?.into_iter().filter(|p| p.home.is_none()) {
            let found: Vec<(String, Value)> = board.read(conn, &p, |state, _| {
                Ok(automations::live(state)
                    .filter(|(_, a)| a.value["enabled"] != false)
                    .map(|(id, a)| (id.to_owned(), a.value.clone()))
                    .collect())
            })?;
            out.extend(found.into_iter().map(|(id, v)| (p.clone(), id, v)));
        }
        Ok(out)
    })
}

fn trigger(value: &Value) -> Option<Trigger> {
    Trigger::from_value(&value["trigger"]).ok()
}

fn schedules(kernel: &Kernel, board: &Board, live: &Live) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let willing = kernel.read(automate::willing)?;
    for (p, id, value) in enabled(kernel, board)? {
        let Some(Trigger::Schedule(cron)) = trigger(&value) else {
            continue;
        };
        let looked = kernel.write(|w| {
            let looked = store::looked(w.conn(), &p.id, &id)?;
            store::set_looked(w.conn(), &p.id, &id, now)?;
            Ok(looked)
        })?;
        let Some(after) = looked else { continue };
        if willing && cron.due(after, now) {
            let cron_line = value["trigger"]["cron"].as_str().unwrap_or_default();
            let f = Fire {
                project: &p.id,
                id: &id,
                value: &value,
                why: format!("its schedule `{cron_line}` came round"),
                dry: false,
                manual: false,
                task: None,
            };
            // A dropped firing is counted in the store; nothing to add.
            let _ = fire(kernel, live, &f);
        }
    }
    Ok(())
}

/// Whether `status` is of kind triage in `project`, by the project's
/// config; models read once per tick.
struct Triage {
    paths: BTreeMap<String, String>,
    models: std::cell::RefCell<BTreeMap<String, Vec<String>>>,
}

impl Triage {
    fn is(&self, project: &str, status: &str) -> bool {
        let mut models = self.models.borrow_mut();
        let names = models.entry(project.to_owned()).or_insert_with(|| {
            self.paths
                .get(project)
                .and_then(|path| crate::homes::status_model(std::path::Path::new(path)).ok())
                .map(|m| {
                    m.statuses
                        .iter()
                        .filter(|s| s.kind == "triage")
                        .map(|s| s.name.clone())
                        .collect()
                })
                .unwrap_or_default()
        });
        names.iter().any(|n| n.eq_ignore_ascii_case(status))
    }
}

/// The task a firing's grants are held to: the task that set it off, or
/// for a pull request, its run's task (what it reads is that run's work).
/// A pull request whose run is gone holds it to no task anyone has.
fn held_to(kernel: &Kernel, what: &Happened) -> Option<String> {
    match what {
        Happened::Pr { run, .. } => Some(
            kernel
                .read(|conn| runner::store::find(conn, run))
                .map_or_else(|_| format!("{run}:gone"), |r| r.task),
        ),
        other => other.task().map(str::to_owned),
    }
}

/// Start reading events from now, on this core's first start: what
/// happened before is history. Called as the worker starts, before the core
/// answers anyone, so nothing done in the first tick's wait is passed over
/// (a run can open and merge its pull request in that time).
pub fn begin(kernel: &Kernel) -> Result<(), RpcError> {
    kernel.write(|w| {
        if store::cursor(w.conn())?.is_none() {
            let last = store::last_seq(w.conn())?;
            store::set_cursor(w.conn(), last)?;
        }
        Ok(())
    })
}

fn events(kernel: &Kernel, board: &Board, live: &Live) -> Result<(), RpcError> {
    let Some(cursor) = kernel.read(store::cursor)? else {
        return begin(kernel);
    };
    let (projects, batch) = kernel.read(|conn| {
        Ok((
            project::all(conn)?,
            store::events_after(conn, cursor, EVENTS_PER_TICK)?,
        ))
    })?;
    let Some(last) = batch.last().map(|e| e.0) else {
        return Ok(());
    };
    let triage = Triage {
        paths: projects
            .iter()
            .map(|p| (p.id.clone(), p.path.clone()))
            .collect(),
        models: std::cell::RefCell::default(),
    };
    let mut happened: Vec<(String, Happened)> = Vec::new();
    kernel.write(|w| {
        for (_, kind, data) in &batch {
            let data: Value = serde_json::from_str(data).unwrap_or_default();
            let run = data["run"]["id"].as_str().unwrap_or_default();
            let before = if kind == "run.changed" {
                store::pr_seen(w.conn(), run)?
            } else {
                None
            };
            let conn = w.conn();
            let look = Lookups {
                triage: &|p, s| triage.is(p, s),
                slack: &|p, t| crate::slack::made::channel(conn, p, t).ok().flatten(),
            };
            let read = read_event(kind, &data, &look, before.as_ref());
            if let Some((run, seen)) = read.pr {
                store::set_pr_seen(w.conn(), &run, &seen)?;
            }
            happened.extend(read.happened);
        }
        store::set_cursor(w.conn(), last)
    })?;
    if happened.is_empty() || !kernel.read(automate::willing)? {
        return Ok(());
    }
    let all = enabled(kernel, board)?;
    for (project, what) in &happened {
        let held = held_to(kernel, what);
        for (p, id, value) in all.iter().filter(|(p, _, _)| &p.id == project) {
            if !trigger(value).is_some_and(|t| t.matches(what)) {
                continue;
            }
            let f = Fire {
                project: &p.id,
                id,
                value,
                why: what.describe(),
                dry: false,
                manual: false,
                task: held.as_deref(),
            };
            let _ = fire(kernel, live, &f);
        }
    }
    Ok(())
}
