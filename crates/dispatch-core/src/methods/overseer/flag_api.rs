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
use runner::model::Run;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::Serialize;

use super::flag::{self, RunRef, Waiting, Who};
use super::live::say_with;
use super::names::Index;
use super::route::{self, Route};
use super::{store, wake};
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

/// `run` as a report names it, from `names`.
fn run_ref(run: &Run, names: &Index) -> RunRef {
    RunRef {
        id: run.id.clone(),
        project: run.project.clone(),
        task: run.task.clone(),
        key: names.key(&run.project, &run.task),
        project_name: names.projects.get(&run.project).cloned(),
    }
}

/// The runs that may wait on this person, oldest first: the newest on its
/// task, not dismissed since it last changed, and unfinished, with an open
/// pull request, or changed since `since`. Only these are read whole.
fn candidates(
    conn: &Connection,
    dismissed_at: &BTreeMap<String, i64>,
    since: i64,
) -> Result<Vec<Run>, RpcError> {
    let all = runner::store::briefs(conn)?;
    // A later run on the same task supersedes an earlier one.
    let newest: BTreeMap<(&str, &str), &str> = all
        .iter()
        .map(|r| ((r.project.as_str(), r.task.as_str()), r.id.as_str()))
        .collect();
    let mut out = Vec::new();
    for r in &all {
        let superseded = newest[&(r.project.as_str(), r.task.as_str())] != r.id;
        let old = !r.unfinished && !r.pr_open && r.updated_at_ms < since;
        let seen = dismissed_at
            .get(&r.id)
            .is_some_and(|at| *at >= r.updated_at_ms);
        if !superseded && !old && !seen {
            out.extend(runner::store::get(conn, &r.id)?);
        }
    }
    Ok(out)
}

/// Gates and questions blocking any session, the Overseer's own included:
/// a tool call it waits on shows in Needs you like any other, though it is
/// never reported to the Overseer, and the Overseer never answers a gate.
/// So does every action it queues for the person's word.
fn blocking(conn: &Connection, names: &Index) -> Result<Vec<Waiting>, RpcError> {
    let overseers = words(conn, "SELECT session FROM overseer_sessions")?;
    let mut out = Vec::new();
    for m in messages::store::open_questions_for_people(conn)? {
        let session = m.from.rsplit_once('/').map(|(_, s)| s.to_owned());
        let run = match &session {
            Some(s) => runner::store::run_of_session(conn, s)?,
            None => None,
        };
        let run = match run {
            Some((id, _)) => runner::store::get(conn, &id)?.map(|r| run_ref(&r, names)),
            None => None,
        };
        let who = match &run {
            Some(r) => Who::Run(r),
            None if session.as_ref().is_some_and(|s| overseers.contains(s)) => Who::Overseer,
            None => Who::Session,
        };
        let asked = flag::asked(&m.body, m.data.as_ref());
        let mut w = match gate_type(&m) {
            // The Overseer's own action: one its policy says to propose
            // waits as a proposal, any other as a gate. Only the core
            // raises one (`gate.ask` refuses clients), as an Overseer's
            // session: anything else never shows as a proposal.
            Some(GateType::OverseerAction) => match m.data.as_ref() {
                Some(d) if d["mode"] == "propose" && matches!(who, Who::Overseer) => {
                    flag::proposal(
                        &m.id,
                        m.choices.as_deref().unwrap_or_default(),
                        d["project"]["id"].as_str(),
                        asked,
                        m.created_at_ms,
                    )
                }
                d => {
                    let project = d.and_then(|d| d["project"]["id"].as_str());
                    flag::Waiting {
                        project: run
                            .as_ref()
                            .map(|r| r.project.clone())
                            .or(project.map(str::to_owned)),
                        ..flag::gate(
                            &m.id,
                            &word(&GateType::OverseerAction),
                            m.choices.as_deref().unwrap_or_default(),
                            who,
                            asked,
                            m.created_at_ms,
                        )
                    }
                }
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

/// Where `run` stands while its agent is not done.
fn not_done(run: &runner::model::Run) -> Option<flag::NotDone> {
    use runner::completion::{HoldKind, blocks};
    blocks(run)?;
    let hold = run.completion.as_ref().and_then(|c| c.hold.as_ref());
    Some(match hold.map(|h| h.kind) {
        None => flag::NotDone::Going,
        Some(HoldKind::Unfinished) => flag::NotDone::Unfinished,
        Some(HoldKind::Unconfirmed) => flag::NotDone::Unconfirmed,
    })
}

/// [`waiting`], its report words naming each task by its key from `names`.
fn waiting_named(conn: &Connection, names: &Index) -> Result<Vec<Waiting>, RpcError> {
    let mut out = blocking(conn, names)?;
    let dismissed_at = dismissals(conn)?;
    let now = kernel::now_ms();
    let offset = crate::methods::clock::offset(conn, now)?;
    let since = now - FAILED_FOR_MS;
    for r in &candidates(conn, &dismissed_at, since)? {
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
        if old || gone {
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
            not_done: not_done(r),
            out_of_usage: usage.is_some(),
            resets: usage
                .and_then(|f| f.resets_at_ms)
                .and_then(|at| runner::limit::resets_words(at, now, offset)),
        };
        out.extend(flag::run(&run_ref(r, names), &view));
    }
    out.extend(departed(conn)?);
    for c in store::list(conn)? {
        if let Some(o) = c.out_of_usage
            && c.state != store::TalkState::Ended
            && dismissed_at.get(&c.id).is_none_or(|at| *at < o.failed)
        {
            let resets = o
                .resets_at_ms
                .and_then(|at| runner::limit::resets_words(at, now, offset));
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

fn usage_failed(r: &Run) -> bool {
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
    let (items, before) = kernel.read(|conn| Ok((waiting(conn)?, told(conn)?)))?;
    let since = kernel.read(since_ms)?.unwrap_or(now);
    let keys: BTreeSet<String> = before.keys().cloned().collect();
    let first = flag::plan(&items, &keys, since);
    let mut to_route: Vec<Waiting> = items
        .iter()
        .filter(|w| first.reports.contains(w) || matches!(before.get(&flag::key(w)), Some(Some(_))))
        .cloned()
        .collect();
    let routes = route::fill(kernel, &mut to_route)?;
    let main = kernel.read(main_conversation)?;
    // Names are only for what is told now: finding them reads every task.
    if to_route.iter().zip(&routes).any(|(item, r)| {
        let was = before.get(&flag::key(item));
        was.is_none() || moved(was, target(r, main.as_ref()))
    }) {
        name(kernel, board, &mut to_route)?;
    }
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
        let main = main_conversation(w.conn())?;
        let mut reported = Vec::new();
        for (item, r) in to_route.iter().zip(&routes) {
            let key = flag::key(item);
            // By key: the routed item carries its `level` and `via`.
            let fresh = plan.reports.iter().any(|p| flag::key(p) == key);
            let target = target(r, main.as_ref());
            if !fresh && !moved(noticed.get(&key), target) {
                continue;
            }
            w.conn().execute(
                "INSERT INTO overseer_flagged (key, conversation) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET conversation = excluded.conversation",
                (&key, target),
            )?;
            if let Some(c) = target {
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

/// Main's open conversation, where what waits on the person is told.
fn main_conversation(conn: &Connection) -> Result<Option<String>, RpcError> {
    Ok(super::scope::of_scope(conn, &super::scope::Scope::Main)?.map(|c| c.id))
}

/// The conversation an item routed to `route` is told in.
fn target<'a>(route: &'a Route, main: Option<&'a String>) -> Option<&'a String> {
    match route {
        Route::Manager(c) => Some(c),
        Route::Person => main,
    }
}

/// Whether an item told before (`was`) was told to a manager it no longer
/// waits on, so the new one, `target`, is told.
fn moved(was: Option<&Option<String>>, target: Option<&String>) -> bool {
    matches!((was, target), (Some(Some(was)), Some(t)) if t != was)
}

/// Put the names in `items`' words, as [`named`] words them. One that
/// waits no more keeps its ids.
fn name(kernel: &Kernel, board: &Board, items: &mut [Waiting]) -> Result<(), RpcError> {
    let names = Index::load(kernel, board);
    let found = kernel.read(|conn| named(conn, &names))?;
    for item in items {
        if let Some(n) = found.iter().find(|n| flag::key(n) == flag::key(item)) {
            item.todo.clone_from(&n.todo);
            item.names.clone_from(&n.names);
        }
    }
    Ok(())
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

/// Whether the agent has flag reports, fired watches or ended commands in `conversation`
/// not yet given to it: only those are worth a turn of its own.
pub fn untold(conn: &Connection, conversation: &str) -> Result<bool, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM overseer_lines
         WHERE conversation = ?1 AND delivered = 0
           AND (key LIKE 'flag:%' OR key LIKE 'watch:%' OR key LIKE 'command:%')",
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

#[cfg(test)]
mod tests {
    use runner::store::{Spec, insert, save};

    use super::*;

    /// The next number of a small repeatable generator, below `n`.
    fn roll(seed: &mut u64, n: u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed % n
    }

    fn random_run(seed: &mut u64, n: usize) -> Run {
        const STATES: [&str; 14] = [
            "starting",
            "working",
            "fixing",
            "waiting",
            "checking",
            "browsing",
            "checks-failed",
            "reviewing",
            "pr-open",
            "landed",
            "closed",
            "failed",
            "interrupted",
            "stopped",
        ];
        let state = STATES[usize::try_from(roll(seed, 14)).unwrap()];
        let pr = (roll(seed, 2) == 0).then(|| {
            let state = ["open", "merged", "closed"][usize::try_from(roll(seed, 3)).unwrap()];
            serde_json::json!({ "number": n, "url": "u", "base": "main", "state": state,
                "pushed": "abc", "openedAtMs": roll(seed, 100) })
        });
        let failure = (roll(seed, 3) == 0)
            .then(|| serde_json::json!({ "kind": "usage-limit", "retryAtMs": 5 }));
        serde_json::from_value(serde_json::json!({
            "id": format!("r-{n}"), "project": format!("p-{}", roll(seed, 2)),
            "task": format!("t-{}", roll(seed, 30)), "agent": "claude", "adapter": "claude",
            "mode": "manual", "state": state, "phase": null, "round": 0, "session": null,
            "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0,
            "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
            "approvedTools": [], "landed": null, "pending": null, "pr": pr, "failure": failure,
            "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
            "usage": runner::model::Usages::default(), "model": null,
            "createdAtMs": 0, "updatedAtMs": roll(seed, 100)
        }))
        .unwrap()
    }

    /// The rules `waiting_named` goes by, over every run read whole.
    fn waits(r: &Run, dismissed_at: &BTreeMap<String, i64>, since: i64) -> bool {
        let state = word(&r.state);
        let open = r.pr.as_ref().is_some_and(|p| p.state == "open");
        let old =
            !(state == "ready" || state == "checks-failed" || open) && r.updated_at_ms < since;
        let gone = match (usage_failed(r), dismissed_at.get(&r.id)) {
            (true, Some(at)) => *at >= r.updated_at_ms,
            (_, at) => at.is_some(),
        };
        !old && !gone
    }

    #[test]
    fn the_runs_read_whole_are_all_that_can_wait_on_the_person() {
        let store = kernel::store::Store::open_in_memory(runner::store::MIGRATIONS).unwrap();
        let conn = store.conn();
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        let (since, mut dismissed) = (50, BTreeMap::new());
        for n in 0..400 {
            insert(conn, &random_run(&mut seed, n), &Spec::default()).unwrap();
            if roll(&mut seed, 3) == 0 {
                let at = usize::try_from(roll(&mut seed, 400)).unwrap();
                save(conn, &random_run(&mut seed, at)).unwrap();
            }
            if roll(&mut seed, 6) == 0 {
                let item = format!("r-{}", roll(&mut seed, 400));
                dismissed.insert(item, i64::try_from(roll(&mut seed, 100)).unwrap());
            }
            let all = runner::store::list(conn).unwrap();
            let want: Vec<&Run> = all
                .iter()
                .enumerate()
                .filter(|(i, r)| {
                    let superseded = all[i + 1..]
                        .iter()
                        .any(|later| later.project == r.project && later.task == r.task);
                    !superseded && waits(r, &dismissed, since)
                })
                .map(|(_, r)| r)
                .collect();
            let got = candidates(conn, &dismissed, since).unwrap();
            let got: Vec<&Run> = got.iter().filter(|r| waits(r, &dismissed, since)).collect();
            assert_eq!(got, want, "after run {n}");
        }
    }
}
