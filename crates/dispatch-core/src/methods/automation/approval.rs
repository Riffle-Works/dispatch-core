//! This machine's approval of each automation. An automation lives in the
//! project's shared line, which teammates and this person's other machines
//! write too; what it may do here is decided here. Its name, trigger,
//! instructions and grants take effect only once this core's operator
//! approved exactly them (and whether it is on, and its hourly cap): the approval is kept in the machine database as
//! a fingerprint of those fields, so a change made anywhere else leaves it
//! unapproved until the operator approves it again. A firing of an
//! unapproved automation does not act: it waits on the person in Needs
//! you (`overseer.attention`, kind `automation`).

use std::fmt::Write;

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const MIGRATIONS: &[Migration] = &[Migration {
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
}];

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

/// An unapproved automation fired: ask the person, once per version.
pub fn ask(conn: &Connection, project: &str, id: &str, fingerprint: &str) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO automation_pending (project, automation, fingerprint, at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (project, automation) DO UPDATE SET fingerprint = excluded.fingerprint,
         at_ms = excluded.at_ms WHERE automation_pending.fingerprint != excluded.fingerprint",
        rusqlite::params![project, id, fingerprint, kernel::now_ms()],
    )?;
    Ok(())
}

/// An automation waiting on its person's approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub project: String,
    pub automation: String,
    pub fingerprint: String,
    pub at_ms: i64,
}

/// Every automation waiting on its person's approval.
pub fn pending(conn: &Connection) -> Result<Vec<Pending>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT project, automation, fingerprint, at_ms FROM automation_pending ORDER BY at_ms",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Pending {
            project: r.get(0)?,
            automation: r.get(1)?,
            fingerprint: r.get(2)?,
            at_ms: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
