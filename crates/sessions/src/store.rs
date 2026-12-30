//! Session records in the machine database.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use terminals::status::{Status, StatusState};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "sessions/0001-sessions",
        sql: "CREATE TABLE sessions (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              kind TEXT NOT NULL,
              client TEXT,
              session_key TEXT UNIQUE,
              label TEXT,
              terminal TEXT,
              cwd TEXT,
              status TEXT,
              observed TEXT,
              started_at_ms INTEGER NOT NULL,
              ended_at_ms INTEGER
          );",
    },
    Migration {
        id: "sessions/0002-tokens",
        sql: "ALTER TABLE sessions ADD COLUMN token_hash TEXT;
              CREATE UNIQUE INDEX sessions_token ON sessions (token_hash);",
    },
    Migration {
        id: "sessions/0003-gates",
        sql: "ALTER TABLE sessions ADD COLUMN waiting_on TEXT;",
    },
    Migration {
        // What a session is for: one line, and a few tags as a JSON list.
        id: "sessions/0004-purpose",
        sql: "ALTER TABLE sessions ADD COLUMN purpose TEXT;
              ALTER TABLE sessions ADD COLUMN tags TEXT;",
    },
];

/// What kind of thing a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A program the core started in a held terminal.
    Terminal,
    /// An agent that joined through the MCP (`dispatch-core mcp`).
    Agent,
}

/// What the core saw itself, beside what the session reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Observed {
    /// The core stopped hearing from it.
    Stalled,
    /// It is over: its program ended, or it left.
    Ended,
}

/// One word for where a session is: the reported state, unless the core saw
/// it stall or end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Working,
    Blocked,
    Done,
    Idle,
    Error,
    Stalled,
    Ended,
}

/// Anything doing work on this machine.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// Stable id: a terminal's id (`t3`), or `<client>-<sid>` for an agent
    /// that joined through the MCP.
    pub id: String,
    /// How others address it: `agent:<operator>/<id>`.
    pub address: String,
    pub kind: Kind,
    /// The agent program, such as `claude-code`, when known.
    pub client: Option<String>,
    /// What it says it is working on.
    pub label: Option<String>,
    /// The terminal it runs in, when the core holds one.
    pub terminal: Option<String>,
    /// Its working folder, when known.
    pub cwd: Option<String>,
    /// `state` in one word; `null` when it reported nothing and the core saw
    /// nothing wrong.
    pub state: Option<State>,
    /// What it reported last (the status signal or the MCP).
    pub status: Option<Status>,
    /// What the core saw itself: `stalled` or `ended`.
    pub observed: Option<Observed>,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    /// The gate (a blocking question to a person) it waits on, while blocked
    /// by one.
    pub waiting_on: Option<String>,
    /// For a teammate's session: the machine it runs on. Such a session is
    /// only shown here; nothing on this machine can act on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// For a teammate's session: the key device that published it, which
    /// is whose it is (the machine is only what that device says).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// For a teammate's session: the name that device has on the team's
    /// signed device list, such as `ada`, when this core has seen the list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// For a teammate's session: the task it works on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// For a teammate's session: the run it works for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// What it is for, in one line: what to bring to it. A teammate's is
    /// their core's words, cleaned and capped here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// A few words to find it by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

const COLUMNS: &str = "id, kind, client, label, terminal, cwd, status, observed, started_at_ms, \
                       ended_at_ms, waiting_on, purpose, tags";

fn word<T: for<'de> Deserialize<'de>>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

pub fn text<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The one word for a session.
pub fn state(status: Option<&Status>, observed: Option<Observed>) -> Option<State> {
    match observed {
        Some(Observed::Ended) => Some(State::Ended),
        Some(Observed::Stalled) => Some(State::Stalled),
        None => status.map(|s| match s.state {
            StatusState::Working => State::Working,
            StatusState::Blocked => State::Blocked,
            StatusState::Done => State::Done,
            StatusState::Idle => State::Idle,
            StatusState::Error => State::Error,
        }),
    }
}

/// Rows become records with the operator's handle in their address.
#[derive(Debug, Clone)]
pub struct Reader {
    pub operator: String,
}

impl Reader {
    fn session(&self, row: &Row<'_>) -> rusqlite::Result<Session> {
        let id: String = row.get(0)?;
        let status: Option<Status> = row
            .get::<_, Option<String>>(6)?
            .and_then(|s| serde_json::from_str(&s).ok());
        let observed: Option<Observed> = row
            .get::<_, Option<String>>(7)?
            .as_deref()
            .map(word)
            .transpose()?;
        Ok(Session {
            address: format!("agent:{}/{id}", self.operator),
            id,
            kind: word(&row.get::<_, String>(1)?)?,
            client: row.get(2)?,
            label: row.get(3)?,
            terminal: row.get(4)?,
            cwd: row.get(5)?,
            state: state(status.as_ref(), observed),
            status,
            observed,
            started_at_ms: row.get(8)?,
            ended_at_ms: row.get(9)?,
            waiting_on: row.get(10)?,
            machine: None,
            device: None,
            who: None,
            task: None,
            run: None,
            purpose: row.get(11)?,
            tags: row
                .get::<_, Option<String>>(12)?
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default(),
        })
    }

    /// Every session, oldest first.
    pub fn list(&self, conn: &Connection) -> Result<Vec<Session>, RpcError> {
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM sessions ORDER BY n"))?;
        let rows = stmt
            .query_map([], |r| self.session(r))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, conn: &Connection, id: &str) -> Result<Option<Session>, RpcError> {
        Ok(conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM sessions WHERE id = ?1"),
                [id],
                |r| self.session(r),
            )
            .optional()?)
    }

    /// A session by id or address.
    pub fn find(&self, conn: &Connection, key: &str) -> Result<Session, RpcError> {
        let id = key.rsplit_once('/').map_or(key, |(_, id)| id);
        self.get(conn, id)?.ok_or_else(|| {
            RpcError::not_found(format!("no session `{key}`"))
                .hint("`dispatch-core session list` shows them.")
        })
    }
}

/// A new session's starting fields.
#[derive(Debug, Clone, Default)]
pub struct New {
    pub id: String,
    pub client: Option<String>,
    pub key: Option<String>,
    pub terminal: Option<String>,
    pub cwd: Option<String>,
}

pub fn insert(conn: &Connection, kind: Kind, new: &New, now_ms: i64) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO sessions (id, kind, client, session_key, terminal, cwd, started_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            &new.id,
            text(&kind),
            &new.client,
            &new.key,
            &new.terminal,
            &new.cwd,
            now_ms,
        ),
    )?;
    Ok(())
}

pub fn set_status(conn: &Connection, id: &str, status: Option<&Status>) -> Result<(), RpcError> {
    let json = status.map(|s| serde_json::to_string(s).unwrap_or_default());
    conn.execute("UPDATE sessions SET status = ?2 WHERE id = ?1", (id, json))?;
    Ok(())
}

pub fn set_observed(
    conn: &Connection,
    id: &str,
    observed: Option<Observed>,
    now_ms: i64,
) -> Result<(), RpcError> {
    let ended = (observed == Some(Observed::Ended)).then_some(now_ms);
    conn.execute(
        "UPDATE sessions SET observed = ?2, ended_at_ms = ?3 WHERE id = ?1",
        (id, observed.map(|o| text(&o)), ended),
    )?;
    Ok(())
}

pub fn set_waiting_on(conn: &Connection, id: &str, gate: Option<&str>) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE sessions SET waiting_on = ?2 WHERE id = ?1",
        (id, gate),
    )?;
    Ok(())
}

pub fn set_label(conn: &Connection, id: &str, label: &str) -> Result<(), RpcError> {
    conn.execute("UPDATE sessions SET label = ?2 WHERE id = ?1", (id, label))?;
    Ok(())
}

pub fn set_purpose(
    conn: &Connection,
    id: &str,
    purpose: &str,
    tags: &[String],
) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE sessions SET purpose = ?2, tags = ?3 WHERE id = ?1",
        (id, purpose, serde_json::to_string(tags).unwrap_or_default()),
    )?;
    Ok(())
}

/// Ids of sessions that ended before `before_ms`.
pub fn ended_before(conn: &Connection, before_ms: i64) -> Result<Vec<String>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT id FROM sessions WHERE observed = 'ended' AND ended_at_ms < ?1")?;
    let ids = stmt
        .query_map([before_ms], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

pub fn set_token_hash(conn: &Connection, id: &str, hash: &str) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE sessions SET token_hash = ?2 WHERE id = ?1",
        (id, hash),
    )?;
    Ok(())
}

/// The session not yet ended that joined with the key hashed to `key`.
pub fn live_by_key(conn: &Connection, key: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT id FROM sessions WHERE session_key = ?1 AND observed IS NOT 'ended'",
            [key],
            |r| r.get(0),
        )
        .optional()?)
}

/// The session a token hash belongs to, and its row number.
pub fn by_token_hash(conn: &Connection, hash: &str) -> Result<Option<(i64, String)>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT n, id FROM sessions WHERE token_hash = ?1",
            [hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// A session's id from its row number.
pub fn id_of_row(conn: &Connection, n: i64) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row("SELECT id FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?)
}

pub fn remove(conn: &Connection, id: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reported(state: StatusState) -> Status {
        Status {
            state,
            kind: None,
            progress: None,
            message: None,
            app: None,
        }
    }

    #[test]
    fn what_the_core_saw_wins_over_what_was_reported() {
        let blocked = reported(StatusState::Blocked);
        assert_eq!(state(Some(&blocked), None), Some(State::Blocked));
        assert_eq!(
            state(Some(&blocked), Some(Observed::Stalled)),
            Some(State::Stalled)
        );
        assert_eq!(state(None, Some(Observed::Ended)), Some(State::Ended));
        assert_eq!(state(None, None), None, "nothing reported, nothing guessed");
    }

    #[test]
    fn only_working_or_silent_sessions_can_stall() {
        assert!(crate::may_stall(None));
        assert!(crate::may_stall(Some(&reported(StatusState::Working))));
        for quiet in [
            StatusState::Idle,
            StatusState::Done,
            StatusState::Blocked,
            StatusState::Error,
        ] {
            assert!(!crate::may_stall(Some(&reported(quiet))));
        }
    }
}
