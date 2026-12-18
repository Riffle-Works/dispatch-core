//! Where a waiting item goes: to the nearest manager first, and to the
//! person only when the policy says they decide it.
//!
//! A run's item starts at its task's milestone, else its board project,
//! else its workspace; a question about the place itself (`PLACE`) at its
//! workspace. It climbs the chain (`scope::parent`) past a container that
//! closed, and past a level whose manager has no open conversation, to the
//! first that has one; with none on the chain, the latest open
//! conversation has it, as before managers. A manager that cannot decide
//! it passes it up with `overseer.ask` (`escalate`), and it starts there
//! from then on, naming in `via` each manager that passed it.
//!
//! What the person decides (`ask` in the policy, a proposal, a departure)
//! never waits on a manager: it waits on the person, told in Main's
//! conversation, and names in `via` the manager it came from.

use std::collections::BTreeMap;

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use super::flag::Waiting;
use super::policy::{self, Mode};
pub use super::route_pick::{Decider, Level, PLACE, Route, decider, pick};
use super::scope::{self, Scope};
use super::store;
use crate::methods::task::refs::TaskRef;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0016-routes",
    sql: "ALTER TABLE overseer_flagged ADD COLUMN conversation TEXT;
          CREATE TABLE overseer_escalated (
              item TEXT PRIMARY KEY,
              scope TEXT NOT NULL,
              via TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
}];

fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

fn task(kernel: &Kernel, t: &TaskRef) -> Option<Value> {
    kernel
        .call(
            operator(),
            "task.get",
            json!({ "project": t.project, "id": t.id }),
        )
        .ok()
}

/// The board container a run's task sits in: the milestone a dispatch put
/// it in (recorded by the core), else its `parent`, when that is a
/// milestone or a board project; else its workspace.
fn start_of(kernel: &Kernel, project: &str, id: &str) -> Result<Scope, RpcError> {
    let queued: Option<String> = kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT milestone FROM milestone_queue WHERE project = ?1 AND task = ?2 LIMIT 1",
                [project, id],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    if let Some(m) = queued {
        return Ok(Scope::Milestone {
            task: TaskRef {
                project: project.into(),
                id: m,
            },
        });
    }
    let me = TaskRef {
        project: project.into(),
        id: id.into(),
    };
    let parent = task(kernel, &me).and_then(|v| v["fields"]["parent"].as_str().map(str::to_owned));
    let found = parent.and_then(|text| {
        let r = kernel
            .call(
                operator(),
                "task.ref",
                json!({ "project": project, "text": text }),
            )
            .ok()?;
        let t: TaskRef = serde_json::from_value(r["found"].clone()).ok()?;
        let kind = task(kernel, &t)?["fields"]["kind"].as_str()?.to_owned();
        match kind.as_str() {
            "milestone" => Some(Scope::Milestone { task: t }),
            "project" => Some(Scope::BoardProject { task: t }),
            _ => None,
        }
    });
    Ok(found.unwrap_or(Scope::Workspace {
        project: project.into(),
    }))
}

/// Whether a container is open: on its board and not done.
fn open(kernel: &Kernel, scope: &Scope) -> bool {
    let Some((_, t)) = scope.container() else {
        return true;
    };
    let Some(v) = task(kernel, t) else {
        return false;
    };
    let status = v["fields"]["status"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let path = kernel.read(|conn| crate::methods::project::resolve(conn, &t.project));
    path.ok()
        .and_then(|p| crate::homes::status_model(std::path::Path::new(&p.path)).ok())
        .is_none_or(|m| !m.is_done(&status))
}

fn key(scope: &Scope) -> String {
    serde_json::to_string(scope).unwrap_or_default()
}

/// Where an item was passed up to, and by whom.
fn escalated(conn: &Connection, item: &str) -> Result<Option<(Scope, Vec<String>)>, RpcError> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT scope, via FROM overseer_escalated WHERE item = ?1",
            [item],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(s, v)| {
        Some((
            serde_json::from_str(&s).ok()?,
            serde_json::from_str(&v).unwrap_or_default(),
        ))
    }))
}

/// Record that the manager named `by` passed `item` up to `to`.
pub fn escalate(conn: &Connection, item: &str, to: &Scope, via: &[String]) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO overseer_escalated (item, scope, via, at_ms) VALUES (?1, ?2, ?3, ?4)",
        (
            item,
            key(to),
            serde_json::to_string(via).unwrap_or_default(),
            kernel::now_ms(),
        ),
    )?;
    Ok(())
}

/// Forget what was passed up of items that no longer wait.
pub fn forget(conn: &Connection, waiting: &[Waiting]) -> Result<(), RpcError> {
    let live: Vec<&str> = waiting.iter().map(|w| w.item.as_str()).collect();
    let mut stmt = conn.prepare("SELECT item FROM overseer_escalated")?;
    let items: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for i in items.iter().filter(|i| !live.contains(&i.as_str())) {
        conn.execute("DELETE FROM overseer_escalated WHERE item = ?1", [i])?;
    }
    Ok(())
}

/// What an item's route is read from, cached across one pass.
#[derive(Default)]
struct Cache {
    starts: BTreeMap<(String, String), Scope>,
    levels: BTreeMap<String, Vec<Level>>,
}

/// `start` and every level above it, up to Main.
fn chain(kernel: &Kernel, cache: &mut Cache, start: &Scope) -> Result<Vec<Level>, RpcError> {
    if let Some(l) = cache.levels.get(&key(start)) {
        return Ok(l.clone());
    }
    let mut out = Vec::new();
    let mut at = start.clone();
    // A chain is at most five levels; the bound keeps a bad record finite.
    for _ in 0..8 {
        let manager = kernel
            .read(|conn| scope::of_scope(conn, &at))?
            .map(|c| c.id);
        out.push(Level {
            name: scope::name(kernel, &at),
            open: open(kernel, &at),
            manager,
            scope: at.clone(),
        });
        if at == Scope::Main {
            break;
        }
        at = scope::parent(kernel, &at)?;
    }
    cache.levels.insert(key(start), out.clone());
    Ok(out)
}

/// Where `w` starts, and who passed it there.
fn start(
    kernel: &Kernel,
    cache: &mut Cache,
    item: &Waiting,
) -> Result<(Scope, Vec<String>), RpcError> {
    if let Some(up) = kernel.read(|conn| escalated(conn, &item.item))? {
        return Ok(up);
    }
    if item.kind == "proposal"
        && let Some(session) = &item.session
        && let Some(c) = kernel.read(|conn| {
            let id = store::conversation_of(conn, session)?;
            id.map_or(Ok(None), |id| store::get(conn, &id))
        })?
    {
        return Ok((c.scope, Vec::new()));
    }
    let workspace = |project: &String| Scope::Workspace {
        project: project.clone(),
    };
    let scope = match (&item.project, &item.task) {
        (Some(project), _) if PLACE.contains(&item.kind.as_str()) => workspace(project),
        (Some(project), Some(task)) => {
            let at = (project.clone(), task.clone());
            if let Some(found) = cache.starts.get(&at) {
                found.clone()
            } else {
                let found = start_of(kernel, project, task)?;
                cache.starts.insert(at, found.clone());
                found
            }
        }
        (Some(project), None) => workspace(project),
        (None, _) => Scope::Main,
    };
    Ok((scope, Vec::new()))
}

/// Whether the person decides `w`, by its kind and the policy where it is.
fn person_decides(conn: &Connection, w: &Waiting) -> Result<bool, RpcError> {
    Ok(match decider(&w.kind, w.gate_type.as_deref()) {
        Decider::Person => true,
        Decider::Manager => false,
        Decider::Policy(kind) => {
            let at = w
                .project
                .as_ref()
                .map_or(policy::Scope::Main, |p| policy::Scope::Workspace {
                    project: p.clone(),
                });
            policy::mode(conn, kind, &at)? == Mode::Ask
        }
    })
}

/// Route each of `items`, filling in its `level` and `via`. An item whose
/// chain cannot be read goes where every item went before managers, the
/// latest open conversation, so one item never holds back the others.
pub fn fill(kernel: &Kernel, items: &mut [Waiting]) -> Result<Vec<Route>, RpcError> {
    let mut cache = Cache::default();
    let fallback = kernel.read(store::latest_open)?.map(|c| (c.id, c.scope));
    let mut out = Vec::with_capacity(items.len());
    for w in items.iter_mut() {
        let r = one(kernel, &mut cache, w, fallback.clone())
            .unwrap_or_else(|_| pick(false, &[], &[], fallback.clone()));
        w.level = r.level;
        w.via = r.via;
        out.push(r.route);
    }
    Ok(out)
}

/// Route one item along its chain.
fn one(
    kernel: &Kernel,
    cache: &mut Cache,
    w: &Waiting,
    fallback: Option<(String, Scope)>,
) -> Result<super::route_pick::Routed, RpcError> {
    let (from, passed) = start(kernel, cache, w)?;
    let levels = chain(kernel, cache, &from)?;
    let person = kernel.read(|conn| person_decides(conn, w))?;
    Ok(pick(person, &passed, &levels, fallback))
}
