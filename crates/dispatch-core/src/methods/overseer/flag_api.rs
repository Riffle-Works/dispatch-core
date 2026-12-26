//! Flagging the person down, done: gather what waits on this person from
//! the gates, the runs and the team departures; report each new one once
//! as a `report` line in the open conversation (and `overseer.flagged`);
//! and let the Overseer wake to tell them (`wake`).
//!
//! The lines and the event cost nothing and are sent whatever the
//! Overseer's state; only waking its agent spends, and that waits on
//! `overseer.willing`.

use std::collections::{BTreeMap, BTreeSet};

use kernel::Kernel;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use messages::gates::{GateType, gate_type};
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::Serialize;

use super::flag::{self, RunRef, Waiting, Who};
use super::live::say_with;
use super::names::Index;
use super::route::{self, Route};
use super::{store, usage, wake};
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
    id: "overseer/0009-flags",
    sql: "CREATE TABLE overseer_flagged (key TEXT PRIMARY KEY);
          CREATE TABLE overseer_flag (only INTEGER PRIMARY KEY CHECK (only = 1), since_ms INTEGER NOT NULL);
          INSERT INTO overseer_flag (only, since_ms)
              VALUES (1, CAST(strftime('%s', 'now') AS INTEGER) * 1000);
          CREATE TABLE overseer_dismissed (item TEXT PRIMARY KEY, at_ms INTEGER NOT NULL);
          CREATE TABLE overseer_wake (conversation TEXT PRIMARY KEY, since_ms INTEGER NOT NULL);
          CREATE TABLE overseer_wakes (at_ms INTEGER NOT NULL);",
    },
    Migration {
        id: "overseer/0010-wake-quiet",
        sql: "ALTER TABLE overseer_wake ADD COLUMN last_ms INTEGER NOT NULL DEFAULT 0;
              UPDATE overseer_wake SET last_ms = since_ms;",
    },
];

/// How long a failed run stays listed as waiting.
const FAILED_FOR_MS: i64 = 7 * 24 * 3_600_000;

/// What `overseer.flagged` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlaggedEvent {
    pub item: Waiting,
}

fn pairs(conn: &Connection, sql: &str) -> Result<BTreeMap<String, String>, RpcError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn words(conn: &Connection, sql: &str) -> Result<BTreeSet<String>, RpcError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn word<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Gates and questions blocking any session, the Overseer's own included:
/// a tool call it waits on shows in Needs you like any other, though it is
/// never reported to the Overseer, and the Overseer never answers a gate.
/// The actions it queues for the person's word are `overseer.actions`'.
fn blocking(conn: &Connection, runs: &BTreeMap<String, RunRef>) -> Result<Vec<Waiting>, RpcError> {
    let run_of = pairs(conn, "SELECT session, run FROM run_sessions")?;
    let overseers = words(conn, "SELECT session FROM overseer_sessions")?;
    let mut out = Vec::new();
    for m in messages::store::open_questions_for_people(conn)? {
        let session = m.from.rsplit_once('/').map(|(_, s)| s.to_owned());
        let run = session
            .as_ref()
            .and_then(|s| run_of.get(s))
            .and_then(|r| runs.get(r));
        let who = match run {
            Some(r) => Who::Run(r),
            None if session.as_ref().is_some_and(|s| overseers.contains(s)) => Who::Overseer,
            None => Who::Session,
        };
        let asked = flag::asked(&m.body, m.data.as_ref());
        let mut w = match gate_type(&m) {
            // The Overseer's own action: a proposal waits on the person as
            // one; anything else it asked is `overseer.actions`'.
            // Only the core raises one (`gate.ask` refuses clients), as an
            // Overseer's session: anything else never shows as a proposal.
            Some(GateType::OverseerAction) => match m.data.as_ref() {
                Some(d) if d["mode"] == "propose" && matches!(who, Who::Overseer) => {
                    flag::proposal(
                        &m.id,
                        m.choices.as_deref().unwrap_or_default(),
                        d["project"]["id"].as_str(),
                        m.created_at_ms,
                    )
                }
                _ => continue,
            },
            Some(ty) => flag::gate(
                &m.id,
                &word(&ty),
                m.choices.as_deref().unwrap_or_default(),
                who,
                asked,
                m.created_at_ms,
            ),
            None => flag::question(&m.id, who, asked, m.created_at_ms),
        };
        w.session = session;
        out.push(w);
    }
    Ok(out)
}

/// Everything waiting on this person now, oldest first within each kind.
pub fn waiting(conn: &Connection) -> Result<Vec<Waiting>, RpcError> {
    waiting_named(conn, &Index::default())
}

/// [`waiting`], each item named from `names` (see [`flag::Names`]).
pub fn named(conn: &Connection, names: &Index) -> Result<Vec<Waiting>, RpcError> {
    let mut items = waiting_named(conn, names)?;
    for w in &mut items {
        // A flag that came named (a departed device) keeps its name.
        let own = w.names.take().and_then(|n| n.title);
        let mut found = names.names(w);
        if found.title.is_none() {
            found.title = own;
        }
        w.names = Some(found);
    }
    Ok(items)
}

/// [`waiting`], its report words naming each task by its key from `names`.
fn waiting_named(conn: &Connection, names: &Index) -> Result<Vec<Waiting>, RpcError> {
    let all = runner::store::list(conn)?;
    let refs: BTreeMap<String, RunRef> = all
        .iter()
        .map(|r| {
            let at = RunRef {
                id: r.id.clone(),
                project: r.project.clone(),
                task: r.task.clone(),
                key: names.key(&r.project, &r.task),
                project_name: names.projects.get(&r.project).cloned(),
            };
            (r.id.clone(), at)
        })
        .collect();
    let mut out = blocking(conn, &refs)?;
    let dismissed_at = dismissals(conn)?;
    let now = kernel::now_ms();
    let since = now - FAILED_FOR_MS;
    for (i, r) in all.iter().enumerate() {
        // A later run on the same task supersedes this one.
        let superseded = all[i + 1..]
            .iter()
            .any(|later| later.project == r.project && later.task == r.task);
        let state = word(&r.state);
        let open = r.pr.as_ref().is_some_and(|p| p.state == "open");
        let waits = state == "ready" || state == "checks-failed" || open;
        let old = !waits && r.updated_at_ms < since;
        // One dismissed while out of usage before shows again when it runs
        // out again.
        let gone = match (usage_failed(r), dismissed_at.get(&r.id)) {
            (true, Some(at)) => *at >= r.updated_at_ms,
            (_, at) => at.is_some(),
        };
        if superseded || old || gone {
            continue;
        }
        let usage = r
            .failure
            .filter(|f| f.kind == runner::limit::FailureKind::UsageLimit);
        // Read only for what a merge answers: a ready run, an open pull request.
        let head = match &r.pr {
            Some(p) if open => Some(p.pushed.clone()),
            _ if state == "ready" => runner::worktree::head(&r.worktree).ok(),
            _ => None,
        };
        let view = flag::RunView {
            head,
            state: if runner::reported::finished(r) {
                "reported".into()
            } else {
                state
            },
            pr: r.pr.as_ref().map(|p| p.number),
            pr_open: open,
            opened_at_ms: r.pr.as_ref().map_or(0, |p| p.opened_at_ms),
            feedback_at_ms: r.pr.as_ref().and_then(|p| p.feedback_at_ms),
            moved: r.pr.as_ref().is_some_and(|p| p.moved_to.is_some()),
            updated_at_ms: r.updated_at_ms,
            security_high: r
                .security
                .as_ref()
                .map_or(0, runner::security::SecurityReview::high),
            security_at_ms: r.security.as_ref().map_or(0, |s| s.at_ms),
            out_of_usage: usage.is_some(),
            resets: usage
                .and_then(|f| f.resets_at_ms)
                .and_then(|at| runner::limit::resets_words(at, now, usage::local_offset(now))),
        };
        out.extend(flag::run(&refs[&r.id], &view));
    }
    out.extend(departed(conn)?);
    for c in store::list(conn)? {
        if let Some(o) = c.out_of_usage
            && c.state != store::TalkState::Ended
            && dismissed_at.get(&c.id).is_none_or(|at| *at < o.failed)
        {
            let resets = o
                .resets_at_ms
                .and_then(|at| runner::limit::resets_words(at, now, usage::local_offset(now)));
            out.push(super::flag_usage::overseer(
                &c.id,
                resets.as_deref(),
                o.failed,
            ));
        }
    }
    for h in runner::milestone_dispatch::held(conn)? {
        let key = names.key(&h.project, &h.task);
        out.push(super::flag_milestone::waiting(&h, key.as_deref()));
    }
    out.extend(super::flag_automation::all(conn)?);
    out.extend(super::flag_connection::all(conn)?);
    out.extend(super::request_store::waiting(conn)?);
    Ok(out)
}

/// The people a server says left a team, each waiting on a decision.
fn departed(conn: &Connection) -> Result<Vec<Waiting>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT team, device, name, why, at_ms FROM team_departures WHERE state = 'asked' ORDER BY at_ms",
    )?;
    let asked = stmt.query_map([], |r| {
        let (team, device): (String, String) = (r.get(0)?, r.get(1)?);
        // Two devices with one name are told apart, as on the team's page.
        let name = match crate::team::members::name_on(conn, &team, &device) {
            Some(name) => name,
            None => r.get(2)?,
        };
        Ok(flag::departure(
            &team,
            &device,
            &name,
            &r.get::<_, String>(3)?,
            r.get(4)?,
        ))
    })?;
    Ok(asked.collect::<rusqlite::Result<_>>()?)
}

fn usage_failed(r: &runner::model::Run) -> bool {
    r.state == runner::model::RunState::Failed
        && r.failure
            .is_some_and(|f| f.kind == runner::limit::FailureKind::UsageLimit)
}

/// What the person dismissed, and when.
fn dismissals(conn: &Connection) -> Result<BTreeMap<String, i64>, RpcError> {
    let mut stmt = conn.prepare("SELECT item, at_ms FROM overseer_dismissed")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Stop listing a run that waits on the person: they have seen it.
pub fn dismiss(conn: &Connection, item: &str) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO overseer_dismissed (item, at_ms) VALUES (?1, ?2)",
        (item, kernel::now_ms()),
    )?;
    Ok(())
}

/// Look once: report what newly waits on the person, each once, to the
/// manager it waits on (`route`); and again to another manager when it
/// moves (passed up, or its container closed). Only what is reported now,
/// or was told to a conversation, is routed: routing reads the board.
pub fn sweep(kernel: &Kernel, board: &Board) -> Result<Vec<Waiting>, RpcError> {
    let now = kernel::now_ms();
    let names = Index::load(kernel, board);
    let (items, before) = kernel.read(|conn| Ok((named(conn, &names)?, told(conn)?)))?;
    let since = kernel.read(since_ms)?.unwrap_or(now);
    let keys: BTreeSet<String> = before.keys().cloned().collect();
    let first = flag::plan(&items, &keys, since);
    let mut to_route: Vec<Waiting> = items
        .iter()
        .filter(|w| first.reports.contains(w) || matches!(before.get(&flag::key(w)), Some(Some(_))))
        .cloned()
        .collect();
    let routes = route::fill(kernel, &mut to_route)?;
    kernel.write(|w| {
        let noticed = told(w.conn())?;
        let since = since_ms(w.conn())?.unwrap_or(now);
        w.conn().execute(
            "INSERT OR IGNORE INTO overseer_flag (only, since_ms) VALUES (1, ?1)",
            [since],
        )?;
        let keys: BTreeSet<String> = noticed.keys().cloned().collect();
        let plan = flag::plan(&items, &keys, since);
        for key in &plan.forget {
            w.conn()
                .execute("DELETE FROM overseer_flagged WHERE key = ?1", [key])?;
        }
        route::forget(w.conn(), &items)?;
        for key in &plan.quiet {
            w.conn().execute(
                "INSERT OR IGNORE INTO overseer_flagged (key) VALUES (?1)",
                [key],
            )?;
        }
        let main = super::scope::of_scope(w.conn(), &super::scope::Scope::Main)?.map(|c| c.id);
        let to = |r: &Route| match r {
            Route::Manager(c) => Some(c.clone()),
            Route::Person => main.clone(),
        };
        let mut reported = Vec::new();
        for (item, r) in to_route.iter().zip(&routes) {
            let key = flag::key(item);
            // By key: the routed item carries its `level` and `via`.
            let fresh = plan.reports.iter().any(|p| flag::key(p) == key);
            let target = to(r);
            // Told before, to a manager it no longer waits on: tell the new one.
            let moved = matches!(noticed.get(&key), Some(Some(was)) if target.as_ref().is_some_and(|t| t != was));
            if !fresh && !moved {
                continue;
            }
            w.conn().execute(
                "INSERT INTO overseer_flagged (key, conversation) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET conversation = excluded.conversation",
                (&key, &target),
            )?;
            if let Some(c) = &target {
                let refs = flag::refs(item);
                say_with(
                    w,
                    c,
                    Some(&report_key(item)),
                    "report",
                    &item.todo,
                    false,
                    Some(&refs),
                )?;
                wake::pending(w.conn(), c, now)?;
            }
            if fresh {
                w.emit("overseer.flagged", &FlaggedEvent { item: item.clone() })?;
                reported.push(item.clone());
            }
        }
        Ok(reported)
    })
}

/// Since when waiting items are reported (none before the first look).
fn since_ms(conn: &Connection) -> Result<Option<i64>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT since_ms FROM overseer_flag WHERE only = 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// What was reported, and to which conversation (none: kept quiet).
fn told(conn: &Connection) -> Result<BTreeMap<String, Option<String>>, RpcError> {
    let mut stmt = conn.prepare("SELECT key, conversation FROM overseer_flagged")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Leave out of the next turn every flag report the agent has not been
/// given whose item no longer waits: the person answered it already, so
/// there is nothing to tell them. Answers how many were left out.
pub fn drop_answered(conn: &Connection, conversation: &str) -> Result<usize, RpcError> {
    let live: BTreeSet<String> = waiting(conn)?.iter().map(report_key).collect();
    let mut stmt = conn.prepare(
        "SELECT key FROM overseer_lines
         WHERE conversation = ?1 AND delivered = 0 AND key LIKE 'flag:%'",
    )?;
    let keys: Vec<String> = stmt
        .query_map([conversation], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut dropped = 0;
    for key in keys.iter().filter(|k| !live.contains(*k)) {
        dropped += conn.execute(
            "UPDATE overseer_lines SET delivered = 1 WHERE conversation = ?1 AND key = ?2",
            (conversation, key),
        )?;
    }
    Ok(dropped)
}

/// Whether the agent has flag reports or fired watches in `conversation`
/// not yet given to it: only those are worth a turn of its own.
pub fn untold(conn: &Connection, conversation: &str) -> Result<bool, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM overseer_lines
         WHERE conversation = ?1 AND delivered = 0
           AND (key LIKE 'flag:%' OR key LIKE 'watch:%')",
        [conversation],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The key a flag's report line carries in the conversation, so an answer
/// can be matched to exactly what was reported, never by reading its words.
/// It names the waiting episode too (when the item began waiting), so a
/// report of an earlier round never covers a later one.
pub fn report_key(item: &super::flag::Waiting) -> String {
    let at = format!("flag:{}:{}", super::flag::key(item), item.at_ms);
    // A run to merge is reported per head: a person's word on one never
    // covers a commit that came after.
    match &item.head {
        Some(head) => format!("{at}:{head}"),
        None => at,
    }
}
