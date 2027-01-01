//! Own-machine care, done: sweep this machine's sessions, report each new
//! stall, wait or finish to the operator once, and nudge a stalled agent.
//! A report is kept (`overseer.reports`), added to the open conversation as
//! a `report` line (which the agent is given as data, never as Dispatch's
//! or its person's words), and sent as `overseer.reported`.
//!
//! Runs and the Overseer's own turns are left out: the runner reports a
//! run's outcome on its task, and a turn is the Overseer itself. Nothing is
//! restarted here: every session care sees is a program someone started by
//! hand, whose work a restart would lose.

use std::collections::BTreeSet;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::care::{self, Plan, Seen};
use super::grants::willing;
use super::live::say_with;
use super::store::{self, LineRefs};
use crate::methods::project;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0005-care",
    sql: "CREATE TABLE overseer_reports (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              session TEXT NOT NULL,
              state TEXT NOT NULL,
              text TEXT NOT NULL,
              nudged INTEGER NOT NULL,
              at_ms INTEGER NOT NULL
          );
          CREATE TABLE overseer_noticed (key TEXT PRIMARY KEY);
          CREATE TABLE overseer_care (only INTEGER PRIMARY KEY CHECK (only = 1), since_ms INTEGER NOT NULL);",
}];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// One report to the operator about a session on this machine.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reported {
    pub n: i64,
    pub session: String,
    /// `stalled`, `blocked` or `finished`.
    pub state: String,
    pub text: String,
    /// Whether the session was sent a nudge.
    pub nudged: bool,
    pub at_ms: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Reports {
    reports: Vec<Reported>,
}

/// What `overseer.reported` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReportedEvent {
    report: Reported,
}

fn seen(s: &Value, holders: &BTreeSet<String>) -> Seen {
    let text = |k: &str| s[k].as_str().map(str::to_owned);
    let id = text("id").unwrap_or_default();
    Seen {
        holds_task: holders.contains(&id) || !s["task"].is_null() || !s["run"].is_null(),
        id,
        address: text("address").unwrap_or_default(),
        client: text("client"),
        state: text("state"),
        waiting_on: text("waitingOn"),
        ended_at_ms: s["endedAtMs"].as_i64(),
    }
}

/// Sessions that are runs' phases or the Overseer's own turns.
fn left_out(conn: &Connection) -> Result<BTreeSet<String>, RpcError> {
    let mut stmt = conn
        .prepare("SELECT session FROM run_sessions UNION SELECT session FROM overseer_sessions")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What care has reported already, and since when it has looked.
fn noticed(conn: &Connection) -> Result<(BTreeSet<String>, Option<i64>), RpcError> {
    let mut stmt = conn.prepare("SELECT key FROM overseer_noticed")?;
    let keys = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let since = conn
        .query_row(
            "SELECT since_ms FROM overseer_care WHERE only = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok((keys, since))
}

/// Keep this sweep's reports, inside one write. A key another sweep kept
/// first is skipped, so two sweeps at once still report once.
fn keep(w: &mut kernel::Write<'_>, plan: &Plan, since: i64) -> Result<Vec<Reported>, RpcError> {
    w.conn().execute(
        "INSERT OR IGNORE INTO overseer_care (only, since_ms) VALUES (1, ?1)",
        [since],
    )?;
    for key in &plan.forget {
        w.conn()
            .execute("DELETE FROM overseer_noticed WHERE key = ?1", [key])?;
    }
    let open = store::latest_open(w.conn())?;
    let mut kept = Vec::new();
    for r in &plan.reports {
        let new = w.conn().execute(
            "INSERT OR IGNORE INTO overseer_noticed (key) VALUES (?1)",
            [&r.key],
        )?;
        if new == 0 {
            continue;
        }
        let at_ms = kernel::now_ms();
        w.conn().execute(
            "INSERT INTO overseer_reports (session, state, text, nudged, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (&r.session, r.state, &r.text, r.nudge, at_ms),
        )?;
        let report = Reported {
            n: w.conn().last_insert_rowid(),
            session: r.session.clone(),
            state: r.state.to_owned(),
            text: r.text.clone(),
            nudged: r.nudge,
            at_ms,
        };
        if let Some(c) = open.as_ref().filter(|_| r.tell) {
            let refs = LineRefs {
                kind: "session".into(),
                session: Some(r.session.clone()),
                state: Some(r.state.to_owned()),
                ..LineRefs::default()
            };
            say_with(w, &c.id, None, "report", &r.text, false, Some(&refs))?;
        }
        w.emit(
            "overseer.reported",
            &ReportedEvent {
                report: report.clone(),
            },
        )?;
        kept.push(report);
    }
    Ok(kept)
}

/// This machine's sessions in a `session.list` answer. Teammates' sessions
/// in shared projects come with the `machine` and `device` that published
/// them; their own core looks after them, so care neither reports them here
/// nor mails them a nudge.
fn this_machines(sessions: &Value) -> impl Iterator<Item = &Value> {
    sessions
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["machine"].is_null() && s["device"].is_null())
}

/// The sessions that hold a task on any board: a claim's holder.
fn holders(kernel: &Kernel, board: &Board) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for p in kernel.read(project::all).unwrap_or_default() {
        let _ = kernel.read(|conn| {
            board.read(conn, &p, |state, _| {
                out.extend(state.claims.values().map(|c| c.holder.clone()));
                Ok(())
            })
        });
    }
    out
}

/// Look at this machine's sessions once. Nothing happens while this core's
/// Overseer is off.
pub fn sweep(kernel: &Kernel, board: &Board) -> Result<Vec<Reported>, RpcError> {
    if !kernel.read(willing)? {
        return Ok(Vec::new());
    }
    let listed = kernel.call(runner::operator(), "session.list", json!({ "ended": true }))?;
    let (skip, (noticed, since)) = kernel.read(|c| Ok((left_out(c)?, noticed(c)?)))?;
    let since = since.unwrap_or_else(kernel::now_ms);
    let holders = holders(kernel, board);
    let all: Vec<Seen> = this_machines(&listed["sessions"])
        .map(|s| seen(s, &holders))
        .filter(|s| !skip.contains(&s.id))
        .collect();
    let plan = care::plan(&all, &noticed, since);
    let kept = kernel.write(|w| keep(w, &plan, since))?;
    for r in kept.iter().filter(|r| r.nudged) {
        let Some(s) = all.iter().find(|s| s.id == r.session) else {
            continue;
        };
        let _ = kernel.call(
            runner::operator(),
            "message.send",
            json!({ "to": [s.address], "body": care::nudge_text() }),
        );
    }
    Ok(kept)
}

fn reports(conn: &Connection) -> Result<Reports, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT n, session, state, text, nudged, at_ms FROM
         (SELECT * FROM overseer_reports ORDER BY n DESC LIMIT 100) ORDER BY n",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Reported {
            n: r.get(0)?,
            session: r.get(1)?,
            state: r.get(2)?,
            text: r.get(3)?,
            nudged: r.get(4)?,
            at_ms: r.get(5)?,
        })
    })?;
    Ok(Reports {
        reports: rows.collect::<Result<_, _>>()?,
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(kernel::methods::event::<ReportedEvent>(
        "overseer.reported",
        "The Overseer reported a session on this machine to its person: it stalled, \
         waits on a person, or finished.",
        "Show `report` to the person; each is sent once.",
    ));
    let b = board.clone();
    table.add(
        method(
            "overseer.care",
            "Look at this machine's sessions now, and report what is new: a session that \
             stalled, waits on a person, or finished. Each is reported once.",
            move |ctx, _: NoParams| {
                Ok(Reports {
                    reports: sweep(ctx.kernel, &b)?,
                })
            },
        )
        .access(Access::Overseer),
    );
    table.add(
        method(
            "overseer.reports",
            "What the Overseer has reported about this machine's sessions, the latest 100.",
            |ctx, _: NoParams| ctx.kernel.read(reports),
        )
        .reads()
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn care_leaves_teammates_sessions_to_their_own_core() {
        let listed = json!([
            { "id": "t1", "state": "blocked" },
            { "id": "dev-a/t3", "state": "blocked", "machine": "m-a", "device": "dev-a" },
            { "id": "dev-b/t4", "state": "stalled", "device": "dev-b" },
        ]);
        let ids: Vec<&Value> = this_machines(&listed).map(|s| &s["id"]).collect();
        assert_eq!(ids, [&json!("t1")]);
    }
}
