//! A firing as its history shows it: what it changed (actions taken), what
//! it asked (actions waiting on, or answered by, the person), what it
//! planned in a dry run, and what its turn cost.

use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::Serialize;

use super::store::{self, Row};
use crate::methods::overseer::automate::{self, Asked};

/// One action a firing's turn asked for.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// The action's id (`overseer.actions`).
    pub action: String,
    pub kind: String,
    pub summary: String,
    /// As `overseer.actions` says: `done`, `queued`, `denied`, `failed` or
    /// `planned`.
    pub state: String,
    pub outcome: Option<String>,
}

/// One firing of an automation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Firing {
    pub id: String,
    pub project: String,
    pub automation: String,
    pub name: String,
    /// What made it fire.
    pub why: String,
    /// A dry run: nothing it asked for was taken.
    pub dry: bool,
    /// A person ran it (`automation.run`).
    pub manual: bool,
    /// `starting`, `running`, `done`, or `failed` (its turn did not start).
    pub state: String,
    pub error: Option<String>,
    /// The Overseer conversation its turn ran in.
    pub conversation: Option<String>,
    /// The grants it ran with.
    pub grants: Vec<String>,
    pub at_ms: i64,
    pub ended_at_ms: Option<i64>,
    /// Actions it took.
    pub changed: Vec<Step>,
    /// Actions it asked the person for, and what came of each.
    pub asked: Vec<Step>,
    /// In a dry run: the actions it would have taken.
    pub planned: Vec<Step>,
    /// What its turn spent, in dollars.
    pub cost_usd: f64,
}

fn step(a: Asked) -> Step {
    Step {
        action: a.id,
        kind: a.kind,
        summary: a.summary,
        state: a.state,
        outcome: a.outcome,
    }
}

fn of(conn: &Connection, r: Row) -> Result<Firing, RpcError> {
    let (mut changed, mut asked, mut planned) = (Vec::new(), Vec::new(), Vec::new());
    let mut cost_usd = 0.0;
    if let Some(c) = &r.conversation {
        for a in automate::actions(conn, c)? {
            match a.state.as_str() {
                "done" => changed.push(step(a)),
                "planned" => planned.push(step(a)),
                _ => asked.push(step(a)),
            }
        }
        cost_usd = automate::get(conn, c)?.map_or(0.0, |c| c.cost_usd());
    }
    Ok(Firing {
        id: r.id,
        project: r.project,
        automation: r.automation,
        name: r.name,
        why: r.why,
        dry: r.dry,
        manual: r.manual,
        state: r.state,
        error: r.error,
        conversation: r.conversation,
        grants: r.grants,
        at_ms: r.at_ms,
        ended_at_ms: r.ended_ms,
        changed,
        asked,
        planned,
        cost_usd,
    })
}

pub fn firing(conn: &Connection, id: &str) -> Result<Firing, RpcError> {
    of(conn, store::get(conn, id)?)
}

pub fn list(
    conn: &Connection,
    project: &str,
    automation: Option<&str>,
    limit: u32,
) -> Result<Vec<Firing>, RpcError> {
    store::list(conn, project, automation, limit)?
        .into_iter()
        .map(|r| of(conn, r))
        .collect()
}
