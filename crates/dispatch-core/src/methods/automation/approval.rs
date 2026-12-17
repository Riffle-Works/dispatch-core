//! This machine's approval of each automation. An automation lives in the
//! project's shared line, which teammates and this person's other machines
//! write too; what it may do here is decided here. Its name, trigger,
//! instructions and grants take effect only once this core's operator
//! approved exactly them (and whether it is on, and its hourly cap): the approval is kept in the machine database as
//! a fingerprint of those fields, so a change made anywhere else leaves it
//! unapproved until the operator approves it again. A firing of an
//! unapproved automation does not act: it waits on the person in Needs
//! you (`overseer.attention`, kind `automation`), which shows the version
//! that fired, whole, so approving it approves what was seen. One item
//! waits per automation (a newer version replaces it), and at most
//! [`ASKS_PER_HOUR`] new ones an hour in each project: automations written
//! elsewhere cannot flood the list. Past the cap, one item per project
//! says more wait ([`Capped`]), so nothing is dropped unsaid.

use std::fmt::Write;

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "automation/0002-approvals",
        sql: "CREATE TABLE automation_approvals (
              project TEXT NOT NULL,
              automation TEXT NOT NULL,
              fingerprint TEXT NOT NULL,
              by TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, automation)
          );
          CREATE TABLE automation_pending (
              project TEXT NOT NULL,
              automation TEXT NOT NULL,
              fingerprint TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, automation)
          );
          ALTER TABLE automation_firings ADD COLUMN task TEXT;",
    },
    Migration {
        id: "automation/0003-pending-shown",
        // What waited before shows no version: it is asked afresh when it fires.
        sql: "DELETE FROM automation_pending;
          ALTER TABLE automation_pending ADD COLUMN value TEXT;
          CREATE TABLE automation_asks (project TEXT NOT NULL, at_ms INTEGER NOT NULL);
          CREATE TABLE automation_capped (
              project TEXT PRIMARY KEY,
              count INTEGER NOT NULL,
              at_ms INTEGER NOT NULL
          );",
    },
];

/// The most new Needs-you items unapproved automations raise in an hour,
/// in each project. Past it, a firing is counted on the project's one
/// "more need approval" item instead.
pub const ASKS_PER_HOUR: usize = 5;
const HOUR_MS: i64 = 3_600_000;

/// `v` with every object's keys in order, so two machines that hold the
/// same automation in a different key order agree on its fingerprint.
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let sorted: Map<String, Value> = keys
                .into_iter()
                .map(|k| (k.clone(), canonical(&map[k])))
                .collect();
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// What an approval covers, as a fingerprint: the automation's name,
/// trigger, instructions and grants (in any order), whether it is on, and
/// its hourly cap. A change to any of them made elsewhere needs approving
/// again: turning a dormant one on, or raising its rate, is a change too.
pub fn fingerprint(value: &Value) -> String {
    let mut grants: Vec<String> = super::fire::grants(value);
    grants.sort();
    grants.dedup();
    let covered = serde_json::json!([
        value["name"],
        canonical(&value["trigger"]),
        value["instructions"],
        grants,
        value["enabled"] != false,
        super::fire::cap(value),
    ]);
    let digest = Sha256::digest(covered.to_string().as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The fingerprint this machine approved for an automation, if any.
pub fn approved(conn: &Connection, project: &str, id: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT fingerprint FROM automation_approvals WHERE project = ?1 AND automation = ?2",
            [project, id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether `value` is what this machine approved for the automation.
pub fn is_approved(
    conn: &Connection,
    project: &str,
    id: &str,
    value: &Value,
) -> Result<bool, RpcError> {
    Ok(approved(conn, project, id)?.as_deref() == Some(fingerprint(value).as_str()))
}

/// Approve the automation as it stands at `fingerprint`; whatever waited
/// on the person for it is answered.
pub fn approve(
    conn: &Connection,
    project: &str,
    id: &str,
    fingerprint: &str,
    by: &str,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO automation_approvals (project, automation, fingerprint, by, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![project, id, fingerprint, by, kernel::now_ms()],
    )?;
    forget(conn, project, id)
}

/// The person passed on approving it: nothing waits on them for it until
/// it fires again.
pub fn forget(conn: &Connection, project: &str, id: &str) -> Result<(), RpcError> {
    conn.execute(
        "DELETE FROM automation_pending WHERE project = ?1 AND automation = ?2",
        [project, id],
    )?;
    Ok(())
}

/// Whether an unapproved firing raises a Needs-you item: an automation
/// already waiting keeps its one item (shown at its newest version);
/// a new one is listed only under its project's hourly cap.
pub fn may_ask(waiting: bool, asked_last_hour: usize) -> bool {
    waiting || asked_last_hour < ASKS_PER_HOUR
}

/// An unapproved automation fired as `value`: ask the person, one item per
/// automation, under its project's hourly cap; past it, the project's
/// [`Capped`] item counts it. Answers whether it is listed on its own.
pub fn ask(
    conn: &Connection,
    project: &str,
    id: &str,
    value: &Value,
    now_ms: i64,
) -> Result<bool, RpcError> {
    let print = fingerprint(value);
    let waiting: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM automation_pending WHERE project = ?1 AND automation = ?2",
            [project, id],
            |r| r.get(0),
        )
        .optional()?;
    if waiting.as_deref() == Some(print.as_str()) {
        return Ok(true);
    }
    conn.execute(
        "DELETE FROM automation_asks WHERE at_ms <= ?1",
        [now_ms - HOUR_MS],
    )?;
    let asked: i64 = conn.query_row(
        "SELECT count(*) FROM automation_asks WHERE project = ?1",
        [project],
        |r| r.get(0),
    )?;
    if !may_ask(
        waiting.is_some(),
        usize::try_from(asked).unwrap_or(usize::MAX),
    ) {
        conn.execute(
            "INSERT INTO automation_capped (project, count, at_ms) VALUES (?1, 1, ?2)
             ON CONFLICT (project) DO UPDATE SET count = count + 1, at_ms = excluded.at_ms",
            rusqlite::params![project, now_ms],
        )?;
        return Ok(false);
    }
    if waiting.is_none() {
        conn.execute(
            "INSERT INTO automation_asks (project, at_ms) VALUES (?1, ?2)",
            rusqlite::params![project, now_ms],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO automation_pending (project, automation, fingerprint, at_ms, value)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![project, id, print, now_ms, value.to_string()],
    )?;
    Ok(true)
}

/// An automation waiting on its person's approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub project: String,
    pub automation: String,
    pub fingerprint: String,
    /// The version that fired, as its collection held it: what approving
    /// the item approves (its fingerprint is `fingerprint`).
    pub value: Value,
    pub at_ms: i64,
}

/// Every automation waiting on its person's approval.
pub fn pending(conn: &Connection) -> Result<Vec<Pending>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT project, automation, fingerprint, at_ms, value FROM automation_pending
         ORDER BY at_ms",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Pending {
            project: r.get(0)?,
            automation: r.get(1)?,
            fingerprint: r.get(2)?,
            at_ms: r.get(3)?,
            value: r
                .get::<_, Option<String>>(4)?
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or(Value::Null),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A project whose unapproved automations fired past the hourly cap: one
/// item says how many firings were not listed on their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capped {
    pub project: String,
    /// Firings past the cap since its person last cleared the item.
    pub count: u64,
    pub at_ms: i64,
}

/// Every project with automations past the cap.
pub fn capped(conn: &Connection) -> Result<Vec<Capped>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT project, count, at_ms FROM automation_capped ORDER BY at_ms")?;
    let rows = stmt.query_map([], |r| {
        Ok(Capped {
            project: r.get(0)?,
            count: u64::try_from(r.get::<_, i64>(1)?).unwrap_or_default(),
            at_ms: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Its person saw the project's "more need approval" item.
pub fn clear_capped(conn: &Connection, project: &str) -> Result<(), RpcError> {
    conn.execute(
        "DELETE FROM automation_capped WHERE project = ?1",
        [project],
    )?;
    Ok(())
}
