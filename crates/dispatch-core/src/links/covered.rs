//! Which changes a sealed snapshot covers.
//!
//! A snapshot replaces the entries before it, so a device that restores one
//! would never see its own changes among them arrive. The device that seals
//! a snapshot therefore puts in the ids of the changes it applied, and why
//! the rules refused any. A member signed that, so the blind home is not
//! asked: it can neither read the ids nor add one. A snapshot from an older
//! core carries none; what it covers then stays queued, as before.

use home::{Ack, Refusal};
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use sequence::Snapshot;
use serde::{Deserialize, Serialize};

use super::outbox::CLEAR_CID;
use crate::homes::Log;

/// The changes a snapshot names at most, the newest: about 50 KB. As many as
/// a home sends as entries at once.
const KEPT: usize = 2000;

/// What snapshots restored here covered, kept to settle this device's own
/// changes and to pass on in the next snapshot sealed here. Made when first
/// written and not a migration, so an older core still opens the database:
/// it does not look at this table, and nothing else depends on it.
const TABLE: &str = "CREATE TABLE IF NOT EXISTS covered (
    n INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL,
    cid TEXT NOT NULL,
    refused TEXT,
    UNIQUE (project, cid)
);";

/// Whether a snapshot was ever restored here, so that there is a table.
fn exists(conn: &Connection) -> Result<bool, RpcError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'covered')",
        [],
        |r| r.get(0),
    )?)
}

/// A change that was applied, and the rules' refusal if they refused it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Covered {
    pub cid: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub refused: Option<serde_json::Value>,
}

/// What the rules said to a change a snapshot covered.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Applied,
    Refused(Refusal),
}

/// What a sealed snapshot holds: the state, and the changes it covers.
#[derive(Debug, Serialize, Deserialize)]
pub struct Sealing {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    #[serde(default)]
    pub covered: Vec<Covered>,
}

fn json_err(e: &serde_json::Error) -> RpcError {
    RpcError::internal(format!("covered: {e}"))
}

/// The changes in this device's own log, oldest first.
fn logged(log: &Log) -> Result<Vec<Covered>, RpcError> {
    let mut out = Vec::new();
    for (cid, ack) in log.acks(KEPT)? {
        if cid.starts_with(CLEAR_CID) {
            continue;
        }
        let refused = match ack {
            Ack::Refused(refusal) => Some(serde_json::to_value(refusal).map_err(|e| json_err(&e))?),
            _ => None,
        };
        out.push(Covered { cid, refused });
    }
    Ok(out)
}

/// The changes a snapshot of `project` taken now covers: those in the log,
/// after those the snapshots it was restored from covered.
pub fn by(conn: &Connection, project: &str, log: &Log) -> Result<Vec<Covered>, RpcError> {
    let mut out = if exists(conn)? {
        kept(conn, project)?
    } else {
        Vec::new()
    };
    out.extend(logged(log)?);
    let extra = out.len().saturating_sub(KEPT);
    Ok(out.split_off(extra))
}

fn kept(conn: &Connection, project: &str) -> Result<Vec<Covered>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT cid, refused FROM covered WHERE project = ?1 ORDER BY n")?;
    let rows = stmt.query_map([project], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (cid, refused) = row?;
        let refused = refused
            .map(|r| serde_json::from_str(&r))
            .transpose()
            .map_err(|e| json_err(&e))?;
        out.push(Covered { cid, refused });
    }
    Ok(out)
}

/// Remember what a snapshot about to be restored covers, and what this log
/// holds, which the snapshot replaces.
pub fn keep(
    conn: &Connection,
    project: &str,
    log: &Log,
    snapshot: &[Covered],
) -> Result<(), RpcError> {
    conn.execute_batch(TABLE)?;
    for c in logged(log)?.iter().chain(snapshot) {
        let refused = c.refused.as_ref().map(ToString::to_string);
        conn.execute(
            "INSERT OR IGNORE INTO covered (project, cid, refused) VALUES (?1, ?2, ?3)",
            (project, &c.cid, refused),
        )?;
    }
    conn.execute(
        "DELETE FROM covered WHERE project = ?1 AND n <= (
             SELECT n FROM covered WHERE project = ?1 ORDER BY n DESC LIMIT 1 OFFSET ?2
         )",
        (project, i64::try_from(KEPT).unwrap_or(i64::MAX)),
    )?;
    Ok(())
}

/// What the rules said to the change `cid`, when a snapshot covered it. A
/// refusal this core cannot read counts as not covered, so the change is not
/// dropped without a word.
pub fn answer(conn: &Connection, project: &str, cid: &str) -> Result<Option<Answer>, RpcError> {
    if !exists(conn)? {
        return Ok(None);
    }
    let row: Option<Option<String>> = conn
        .query_row(
            "SELECT refused FROM covered WHERE project = ?1 AND cid = ?2",
            [project, cid],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match row {
        None => None,
        Some(None) => Some(Answer::Applied),
        Some(Some(refusal)) => serde_json::from_str(&refusal).ok().map(Answer::Refused),
    })
}

#[cfg(test)]
mod tests {
    use home::Command;
    use serde_json::json;

    use super::*;

    fn board() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    /// A log where `c-1` made a task and `c-2` named one that is not there.
    fn log() -> Log {
        let mut log = Log::in_memory().unwrap();
        let create = Command::Create {
            id: "t-1".into(),
            fields: serde_json::from_value(json!({ "title": "A" })).unwrap(),
        };
        log.submit("c-1", "human:alice", 1, &create).unwrap();
        let remove = Command::Remove { id: "t-9".into() };
        log.submit("c-2", "human:alice", 2, &remove).unwrap();
        log.submit("clear:3", "server", 3, &Command::Clear { fact: json!(1) })
            .unwrap();
        log
    }

    fn cids(list: &[Covered]) -> Vec<&str> {
        list.iter().map(|c| c.cid.as_str()).collect()
    }

    #[test]
    fn what_a_snapshot_covered_is_known_and_passed_on() {
        let (bob, alice) = (board(), board());
        let list = by(&bob, "p", &log()).unwrap();
        assert_eq!(cids(&list), ["c-1", "c-2"], "no clear entry");

        // Alice restores it: her empty log no longer tells her.
        let empty = Log::in_memory().unwrap();
        keep(&alice, "p", &empty, &list).unwrap();
        assert_eq!(answer(&alice, "p", "c-1").unwrap(), Some(Answer::Applied));
        assert_eq!(
            answer(&alice, "p", "c-2").unwrap(),
            Some(Answer::Refused(Refusal::UnknownTask { id: "t-9".into() }))
        );
        assert_eq!(answer(&alice, "p", "c-3").unwrap(), None);
        assert_eq!(answer(&alice, "q", "c-1").unwrap(), None);
        // The next snapshot, sealed by her, still names them.
        assert_eq!(by(&alice, "p", &empty).unwrap(), list);
    }

    #[test]
    fn a_core_without_the_table_opens_the_database_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machine.db");
        let open = || kernel::store::Store::open(&path, super::super::outbox::MIGRATIONS);
        let store = open().unwrap();
        keep(store.conn(), "p", &log(), &[]).unwrap();
        drop(store);
        // It knows only the migrations from before the table.
        let store = open().unwrap();
        assert_eq!(
            answer(store.conn(), "p", "c-1").unwrap(),
            Some(Answer::Applied)
        );
    }

    #[test]
    fn a_restore_keeps_what_the_log_it_replaces_said() {
        let conn = board();
        keep(&conn, "p", &log(), &[]).unwrap();
        assert_eq!(answer(&conn, "p", "c-1").unwrap(), Some(Answer::Applied));
    }

    #[test]
    fn only_the_newest_are_kept() {
        let conn = board();
        let many: Vec<Covered> = (0..KEPT + 5)
            .map(|n| Covered {
                cid: format!("c{n}"),
                refused: None,
            })
            .collect();
        let empty = Log::in_memory().unwrap();
        keep(&conn, "p", &empty, &many).unwrap();
        let kept = by(&conn, "p", &empty).unwrap();
        assert_eq!((kept.len(), kept[0].cid.as_str()), (KEPT, "c5"));
    }

    #[test]
    fn an_unreadable_refusal_does_not_settle_a_change() {
        let conn = board();
        let odd = Covered {
            cid: "c-1".into(),
            refused: Some(json!({ "fromLater": {} })),
        };
        keep(&conn, "p", &Log::in_memory().unwrap(), &[odd]).unwrap();
        assert_eq!(answer(&conn, "p", "c-1").unwrap(), None);
    }

    #[test]
    fn older_and_newer_cores_read_each_others_snapshots() {
        let snapshot = Snapshot {
            n: 200,
            head: 150,
            state: json!({}),
        };
        let old = serde_json::to_vec(&snapshot).unwrap();
        let read: Sealing = serde_json::from_slice(&old).unwrap();
        assert_eq!((read.snapshot.n, read.covered.len()), (200, 0));
        let new = serde_json::to_vec(&Sealing {
            snapshot: snapshot.clone(),
            covered: vec![Covered {
                cid: "c-1".into(),
                refused: None,
            }],
        })
        .unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&new).unwrap(), snapshot);
    }
}
