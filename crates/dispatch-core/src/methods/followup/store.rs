//! Follow-ups in the machine database: a person's own todo items, each
//! tied to the session or run that produced it. Personal records stay off
//! the line (decision 3 of `docs/plans/2026-12-06-linear-parity.md`).

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "followup/0001-followups",
    sql: "CREATE TABLE followups (
            id TEXT PRIMARY KEY,
            owner TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT,
            session TEXT,
            run TEXT,
            created_by TEXT NOT NULL,
            origin TEXT NOT NULL,
            state TEXT NOT NULL,
            snoozed_until_ms INTEGER,
            project TEXT,
            task TEXT,
            key TEXT,
            created_ms INTEGER NOT NULL,
            updated_ms INTEGER NOT NULL
          );
          CREATE INDEX followups_owner ON followups (owner, state);
          CREATE INDEX followups_session ON followups (session);
          CREATE UNIQUE INDEX followups_captured ON followups (session, key)
            WHERE key IS NOT NULL;
          CREATE TABLE followup_scan (
            name TEXT PRIMARY KEY,
            mark INTEGER NOT NULL
          );",
}];

/// Where a follow-up stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Open,
    Done,
    Dropped,
    /// Hidden until `snoozedUntilMs`, then open again.
    Snoozed,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Done => "done",
            State::Dropped => "dropped",
            State::Snoozed => "snoozed",
        }
    }

    fn of(word: &str) -> State {
        match word {
            "done" => State::Done,
            "dropped" => State::Dropped,
            "snoozed" => State::Snoozed,
            _ => State::Open,
        }
    }
}

/// How a follow-up was filed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// An agent session filed it with the tool.
    Agent,
    /// Pulled from a session's or run's final message.
    Captured,
    /// The person filed it.
    Person,
}

impl Origin {
    fn word(self) -> &'static str {
        match self {
            Origin::Agent => "agent",
            Origin::Captured => "captured",
            Origin::Person => "person",
        }
    }

    fn of(word: &str) -> Origin {
        match word {
            "agent" => Origin::Agent,
            "captured" => Origin::Captured,
            _ => Origin::Person,
        }
    }
}

/// One follow-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Followup {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The person it belongs to.
    pub owner: String,
    /// The session that produced it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The run that produced it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// `session:<id>` when an agent filed it, else the person's actor.
    pub created_by: String,
    pub origin: Origin,
    /// A snooze that has ended reads as `open`.
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The task it is tied to, or was promoted into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl Followup {
    /// As it reads at `now_ms`: a snooze that has ended is open again.
    pub fn at(mut self, now_ms: i64) -> Followup {
        if self.state == State::Snoozed && self.snoozed_until_ms.is_none_or(|t| t <= now_ms) {
            self.state = State::Open;
            self.snoozed_until_ms = None;
        }
        self
    }
}

const COLUMNS: &str = "id, title, body, owner, session, run, created_by, origin, state, \
                       snoozed_until_ms, project, task, created_ms, updated_ms";

fn row(r: &Row<'_>) -> rusqlite::Result<Followup> {
    Ok(Followup {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        owner: r.get(3)?,
        session: r.get(4)?,
        run: r.get(5)?,
        created_by: r.get(6)?,
        origin: Origin::of(&r.get::<_, String>(7)?),
        state: State::of(&r.get::<_, String>(8)?),
        snoozed_until_ms: r.get(9)?,
        project: r.get(10)?,
        task: r.get(11)?,
        created_ms: r.get(12)?,
        updated_ms: r.get(13)?,
    })
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Followup>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM followups WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

/// The follow-up a session already captured under `key`.
pub fn captured(conn: &Connection, session: &str, key: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT id FROM followups WHERE session = ?1 AND key = ?2",
            [session, key],
            |r| r.get(0),
        )
        .optional()?)
}

/// Every follow-up of `owner`, newest first.
pub fn of_owner(conn: &Connection, owner: &str) -> Result<Vec<Followup>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM followups WHERE owner = ?1 ORDER BY created_ms DESC, id"
    ))?;
    let rows = stmt.query_map([owner], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Write a follow-up whole, new or changed. `key` is kept once set.
pub fn put(conn: &Connection, f: &Followup, key: Option<&str>) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO followups
           (id, title, body, owner, session, run, created_by, origin, state,
            snoozed_until_ms, project, task, created_ms, updated_ms, key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT (id) DO UPDATE SET
           title = ?2, body = ?3, state = ?9, snoozed_until_ms = ?10,
           project = ?11, task = ?12, updated_ms = ?14",
        rusqlite::params![
            f.id,
            f.title,
            f.body,
            f.owner,
            f.session,
            f.run,
            f.created_by,
            f.origin.word(),
            f.state.word(),
            f.snoozed_until_ms,
            f.project,
            f.task,
            f.created_ms,
            f.updated_ms,
            key,
        ],
    )?;
    Ok(())
}

/// A scanner's watermark, 0 before its first pass.
pub fn mark(conn: &Connection, name: &str) -> Result<i64, RpcError> {
    Ok(conn
        .query_row(
            "SELECT mark FROM followup_scan WHERE name = ?1",
            [name],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

pub fn set_mark(conn: &Connection, name: &str, mark: i64) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO followup_scan (name, mark) VALUES (?1, ?2)
         ON CONFLICT (name) DO UPDATE SET mark = ?2",
        rusqlite::params![name, mark],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snoozed(until: Option<i64>) -> Followup {
        Followup {
            id: "f-1".into(),
            title: "t".into(),
            body: None,
            owner: "human:me".into(),
            session: None,
            run: None,
            created_by: "human:me".into(),
            origin: Origin::Person,
            state: State::Snoozed,
            snoozed_until_ms: until,
            project: None,
            task: None,
            created_ms: 0,
            updated_ms: 0,
        }
    }

    #[test]
    fn a_snooze_that_has_ended_reads_as_open() {
        assert_eq!(snoozed(Some(100)).at(99).state, State::Snoozed);
        let back = snoozed(Some(100)).at(100);
        assert_eq!(back.state, State::Open);
        assert_eq!(back.snoozed_until_ms, None);
        assert_eq!(snoozed(None).at(0).state, State::Open);
    }
}
