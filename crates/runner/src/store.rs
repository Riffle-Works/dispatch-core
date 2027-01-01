//! Runs and their log in the machine database.
//!
//! A run is kept as one JSON document with its id, session and state beside
//! it for lookups; what only its host needs (the prompt, the program, extra
//! environment) is kept apart and never listed. The host names each entry it
//! sends with a key of its own, so an entry sent twice across a core restart
//! is stored once.

use std::collections::BTreeMap;

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Phase, Run};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "runner/0001-runs",
        sql: "CREATE TABLE runs (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              state TEXT NOT NULL,
              data TEXT NOT NULL,
              spec TEXT NOT NULL
          );
          CREATE TABLE run_sessions (
              session TEXT PRIMARY KEY,
              run TEXT NOT NULL,
              phase TEXT NOT NULL
          );
          CREATE TABLE run_entries (
              run TEXT NOT NULL,
              n INTEGER NOT NULL,
              key TEXT,
              at_ms INTEGER NOT NULL,
              data TEXT NOT NULL,
              PRIMARY KEY (run, n),
              UNIQUE (run, key)
          );",
    },
    Migration {
        // What the workers ask every second, kept by SQLite itself on every
        // write, so an idle core never reads the documents of finished runs.
        // `unfinished` is what `Run::is_unfinished` says. A document that is
        // not JSON counts as empty here, so it cannot stop a core starting.
        id: "runner/0011-unfinished-runs",
        sql: "ALTER TABLE runs ADD COLUMN project TEXT GENERATED ALWAYS AS
                  (json_extract(iif(json_valid(data), data, '{}'), '$.project'));
              ALTER TABLE runs ADD COLUMN task TEXT GENERATED ALWAYS AS
                  (json_extract(iif(json_valid(data), data, '{}'), '$.task'));
              ALTER TABLE runs ADD COLUMN updated_at_ms INTEGER GENERATED ALWAYS AS
                  (json_extract(iif(json_valid(data), data, '{}'), '$.updatedAtMs'));
              ALTER TABLE runs ADD COLUMN pr_open INTEGER GENERATED ALWAYS AS
                  (json_extract(iif(json_valid(data), data, '{}'), '$.pr.state') IS 'open');
              ALTER TABLE runs ADD COLUMN unfinished INTEGER GENERATED ALWAYS AS
                  (state NOT IN ('landed', 'closed', 'failed', 'stopped')
                   OR json_extract(iif(json_valid(data), data, '{}'), '$.pending') IS NOT NULL
                   OR json_extract(iif(json_valid(data), data, '{}'), '$.failure.retryAtMs')
                      IS NOT NULL);
              CREATE INDEX runs_unfinished ON runs (n) WHERE unfinished;
              CREATE INDEX runs_brief ON runs
                  (n, id, project, task, updated_at_ms, pr_open, unfinished);",
    },
];

/// What only the run's host needs: how to start the agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    /// The agent program (a path or a name on `PATH`).
    pub program: String,
    /// The opening prompt of the work phase.
    pub prompt: String,
    /// Extra environment for the agent, set by whoever dispatched it.
    pub env: BTreeMap<String, String>,
    /// For a one-shot agent: its argv, with `{prompt}` where the prompt goes.
    pub template: Vec<String>,
    /// The opening prompt of the phase running now, when not the work
    /// phase (a review, a fix round).
    #[serde(default)]
    pub current: String,
    /// Set once the core tried the run again by itself when its usage
    /// reset: it does so only once.
    #[serde(default)]
    pub retried_at_reset: bool,
    /// The agent's process, as its host last reported it: a core that
    /// starts again stops it before resuming its session, so no two run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pid: Option<u32>,
    /// The host that spawned the agent, as it reported `agent_pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_parent: Option<u32>,
    /// When the core recorded `agent_pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_spawned_ms: Option<i64>,
    /// When the machine had started, as the core recorded `agent_pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_boot_s: Option<i64>,
    /// Set while the phase running now resumed the agent after a core
    /// restart and the agent has done nothing yet: if it fails then, its
    /// session could not be resumed, and the run is interrupted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restarted: bool,
    /// Where the run was before it came here from another computer: back in
    /// a project it has been in, it is on its old task again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub been: Vec<crate::parcel::Place>,
}

/// One entry in a run's log: what the agent said or did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Its place in the run's log, from 1.
    #[serde(default)]
    pub n: u64,
    /// `system`, `assistant`, `tool`, `result`, `approval`, `usage`, `error`,
    /// `review`, `verify` or `merge`.
    pub kind: String,
    pub text: String,
    /// The phase that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    #[serde(default)]
    pub at_ms: i64,
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn parse<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, RpcError> {
    serde_json::from_str(raw).map_err(|e| RpcError::internal(format!("a stored run: {e}")))
}

pub fn insert(conn: &Connection, run: &Run, spec: &Spec) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO runs (id, state, data, spec) VALUES (?1, ?2, ?3, ?4)",
        (&run.id, state_word(run), json(run), json(spec)),
    )?;
    Ok(())
}

fn state_word(run: &Run) -> String {
    serde_json::to_value(run.state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub fn save(conn: &Connection, run: &Run) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE runs SET state = ?2, data = ?3 WHERE id = ?1",
        (&run.id, state_word(run), json(run)),
    )?;
    Ok(())
}

pub fn save_spec(conn: &Connection, id: &str, spec: &Spec) -> Result<(), RpcError> {
    conn.execute("UPDATE runs SET spec = ?2 WHERE id = ?1", (id, json(spec)))?;
    Ok(())
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Run>, RpcError> {
    conn.query_row("SELECT data FROM runs WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .optional()?
    .map(|raw| parse(&raw))
    .transpose()
}

pub fn find(conn: &Connection, id: &str) -> Result<Run, RpcError> {
    get(conn, id)?.ok_or_else(|| {
        RpcError::not_found(format!("no run `{id}`")).hint("`dispatch-core run list` shows them.")
    })
}

pub fn spec(conn: &Connection, id: &str) -> Result<Spec, RpcError> {
    let raw: String = conn.query_row("SELECT spec FROM runs WHERE id = ?1", [id], |r| r.get(0))?;
    parse(&raw)
}

/// Every run, oldest first.
pub fn list(conn: &Connection) -> Result<Vec<Run>, RpcError> {
    let mut stmt = conn.prepare("SELECT data FROM runs ORDER BY n")?;
    let raws: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    raws.iter().map(|r| parse(r)).collect()
}

/// The runs on a task, oldest first. A run keeps what its task was called
/// by when it started: its id or its `key`, in any case (`app-4`).
pub fn on_task(
    conn: &Connection,
    project: &str,
    task: &str,
    key: Option<&str>,
) -> Result<Vec<Run>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT data FROM runs WHERE n IN (
             SELECT n FROM runs INDEXED BY runs_brief
             WHERE project = ?1 AND lower(task) IN (lower(?2), lower(?3))) ORDER BY n",
    )?;
    let raws: Vec<String> = stmt
        .query_map((project, task, key), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    raws.iter().map(|r| parse(r)).collect()
}

/// The runs something may still happen to by itself (`Run::is_unfinished`),
/// oldest first. What the workers look through every second: its cost does
/// not grow with the runs that finished.
pub fn unfinished(conn: &Connection) -> Result<Vec<Run>, RpcError> {
    let mut stmt = conn.prepare("SELECT data FROM runs WHERE unfinished ORDER BY n")?;
    let raws: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    raws.iter().map(|r| parse(r)).collect()
}

/// A run without its document: which task it is on, and whether it still
/// matters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub id: String,
    pub project: String,
    pub task: String,
    pub updated_at_ms: i64,
    /// Whether its pull request is open, as last seen.
    pub pr_open: bool,
    /// `Run::is_unfinished`.
    pub unfinished: bool,
}

/// Every run in brief, oldest first, read from an index alone.
pub fn briefs(conn: &Connection) -> Result<Vec<Brief>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, project, task, updated_at_ms, pr_open, unfinished
         FROM runs INDEXED BY runs_brief ORDER BY n",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Brief {
            id: r.get(0)?,
            project: r.get(1)?,
            task: r.get(2)?,
            updated_at_ms: r.get(3)?,
            pr_open: r.get(4)?,
            unfinished: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Record that `session` runs `phase` of `run`.
pub fn bind_session(
    conn: &Connection,
    session: &str,
    run: &str,
    phase: Phase,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO run_sessions (session, run, phase) VALUES (?1, ?2, ?3)",
        (session, run, json(&phase).trim_matches('"')),
    )?;
    Ok(())
}

/// Every session the agent of `run` worked in, newest first. A reviewer's
/// session is not the agent's: it shares none of its mail.
pub fn sessions_of(conn: &Connection, run: &str) -> Result<Vec<String>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT session FROM run_sessions WHERE run = ?1 AND phase != 'review'
         ORDER BY rowid DESC",
    )?;
    let rows = stmt.query_map([run], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The run a session works for, and in which phase.
pub fn run_of_session(
    conn: &Connection,
    session: &str,
) -> Result<Option<(String, Phase)>, RpcError> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT run, phase FROM run_sessions WHERE session = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(run, phase)| Ok((run, parse(&format!("\"{phase}\""))?)))
        .transpose()
}

/// Add an entry at the end of the log, numbering it. `None` when an entry
/// with the same `key` was already added.
/// Whether a run's log holds an entry under `key`.
pub fn has_entry(conn: &Connection, run: &str, key: &str) -> Result<bool, RpcError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM run_entries WHERE run = ?1 AND key = ?2",
            (run, key),
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn add_entry(
    conn: &Connection,
    run: &str,
    key: Option<&str>,
    mut entry: Entry,
) -> Result<Option<Entry>, RpcError> {
    if let Some(key) = key {
        let seen: Option<i64> = conn
            .query_row(
                "SELECT n FROM run_entries WHERE run = ?1 AND key = ?2",
                (run, key),
                |r| r.get(0),
            )
            .optional()?;
        if seen.is_some() {
            return Ok(None);
        }
    }
    entry.n = next_entry(conn, run)?;
    conn.execute(
        "INSERT INTO run_entries (run, n, key, at_ms, data) VALUES (?1, ?2, ?3, ?4, ?5)",
        (
            run,
            i64::try_from(entry.n).unwrap_or(i64::MAX),
            key,
            entry.at_ms,
            json(&entry),
        ),
    )?;
    Ok(Some(entry))
}

/// The next free entry number in a run's log.
fn next_entry(conn: &Connection, run: &str) -> Result<u64, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT coalesce(max(n), 0) FROM run_entries WHERE run = ?1",
        [run],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(n).unwrap_or(0) + 1)
}

/// A run's log, oldest first, after entry `after`.
pub fn entries(conn: &Connection, run: &str, after: u64) -> Result<Vec<Entry>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT data FROM run_entries WHERE run = ?1 AND n > ?2 ORDER BY n")?;
    let raws: Vec<String> = stmt
        .query_map((run, i64::try_from(after).unwrap_or(i64::MAX)), |r| {
            r.get(0)
        })?
        .collect::<Result<_, _>>()?;
    raws.iter().map(|r| parse(r)).collect()
}

/// The text of the last entry of `kind` a phase wrote, such as a review's
/// final message.
pub fn last_text(
    conn: &Connection,
    run: &str,
    kind: &str,
    phase: Phase,
) -> Result<Option<String>, RpcError> {
    Ok(entries(conn, run, 0)?
        .into_iter()
        .rev()
        .find(|e| e.kind == kind && e.phase == Some(phase))
        .map(|e| e.text))
}

/// The agent's latest final message from any of `phases`.
pub fn last_result(
    conn: &Connection,
    run: &str,
    phases: &[Phase],
) -> Result<Option<String>, RpcError> {
    Ok(entries(conn, run, 0)?
        .into_iter()
        .rev()
        .find(|e| e.kind == "result" && e.phase.is_some_and(|p| phases.contains(&p)))
        .map(|e| e.text))
}

/// For a JSON value carried in an entry's text.
pub fn text_of(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}
