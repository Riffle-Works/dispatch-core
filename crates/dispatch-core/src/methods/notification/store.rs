//! What a person did with each notification (read, snoozed, archived,
//! deleted, delivered) and their delivery settings, in the machine
//! database. The notifications themselves are derived from boards; only
//! these marks are stored, keyed by the notification's stable id.

use std::collections::BTreeMap;

use kernel::rpc::RpcError;
use kernel::store::Migration;
use notify::delivery::Settings;
use rusqlite::{Connection, OptionalExtension};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "notification/0001-state",
    sql: "CREATE TABLE notification_state (
            person TEXT NOT NULL,
            project TEXT NOT NULL,
            id TEXT NOT NULL,
            read INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0,
            snoozed_until_ms INTEGER,
            delivered INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (person, project, id)
          );
          CREATE TABLE notification_settings (
            person TEXT PRIMARY KEY,
            settings TEXT NOT NULL
          );",
}];

/// One notification's marks. The default is fresh: unread, undelivered.
// Independent marks, each its own column.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub read: bool,
    pub archived: bool,
    pub deleted: bool,
    pub snoozed_until_ms: Option<i64>,
    pub delivered: bool,
}

impl Marks {
    /// Whether it shows in the inbox now (archived ones show only when
    /// asked for).
    pub fn shows(&self, now_ms: i64, archived: bool) -> bool {
        !self.deleted
            && (archived || !self.archived)
            && self.snoozed_until_ms.is_none_or(|t| t <= now_ms)
    }

    /// Whether it still has to reach the person.
    pub fn fresh(&self, now_ms: i64) -> bool {
        !self.delivered && !self.read && self.shows(now_ms, false)
    }
}

/// Every mark `person` has, by (project, id).
pub fn marks(
    conn: &Connection,
    person: &str,
) -> Result<BTreeMap<(String, String), Marks>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT project, id, read, archived, deleted, snoozed_until_ms, delivered
         FROM notification_state WHERE person = ?1",
    )?;
    let rows = stmt.query_map([person], |r| {
        Ok((
            (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
            Marks {
                read: r.get(2)?,
                archived: r.get(3)?,
                deleted: r.get(4)?,
                snoozed_until_ms: r.get(5)?,
                delivered: r.get(6)?,
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Write one notification's marks.
pub fn put(
    conn: &Connection,
    person: &str,
    project: &str,
    id: &str,
    m: &Marks,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO notification_state
           (person, project, id, read, archived, deleted, snoozed_until_ms, delivered)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (person, project, id) DO UPDATE SET
           read = ?4, archived = ?5, deleted = ?6, snoozed_until_ms = ?7, delivered = ?8",
        rusqlite::params![
            person,
            project,
            id,
            m.read,
            m.archived,
            m.deleted,
            m.snoozed_until_ms,
            m.delivered
        ],
    )?;
    Ok(())
}

pub fn settings(conn: &Connection, person: &str) -> Result<Settings, RpcError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT settings FROM notification_settings WHERE person = ?1",
            [person],
            |r| r.get(0),
        )
        .optional()?;
    match text {
        Some(text) => serde_json::from_str(&text)
            .map_err(|e| RpcError::internal(format!("notification settings read back oddly: {e}"))),
        None => Ok(Settings::default()),
    }
}

pub fn set_settings(conn: &Connection, person: &str, s: &Settings) -> Result<(), RpcError> {
    let text = serde_json::to_string(s)
        .map_err(|e| RpcError::internal(format!("notification settings: {e}")))?;
    conn.execute(
        "INSERT INTO notification_settings (person, settings) VALUES (?1, ?2)
         ON CONFLICT (person) DO UPDATE SET settings = ?2",
        [person, &text],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snoozed_notification_returns_when_its_snooze_ends() {
        let m = Marks {
            snoozed_until_ms: Some(100),
            ..Marks::default()
        };
        assert!(!m.shows(99, false));
        assert!(m.shows(100, false));
        assert!(m.fresh(100));
        let archived = Marks {
            archived: true,
            ..Marks::default()
        };
        assert!(!archived.shows(0, false));
        assert!(archived.shows(0, true));
        assert!(!archived.fresh(0));
    }
}
