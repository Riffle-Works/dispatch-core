//! Connections to Linear and GitHub, kept in the machine database: the
//! token, what to sync with, the mapping, and the sync's own bookkeeping.
//! None of it enters a line; the token never leaves this machine.

use integrate::engine::Summary;
use integrate::map::Mapping;
use integrate::state::SyncState;
use integrate::tracker::Provider;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "sync/0002-connections",
        sql: "CREATE TABLE sync_connections (
              project TEXT NOT NULL,
              provider TEXT NOT NULL,
              token TEXT NOT NULL,
              settings TEXT NOT NULL,
              state TEXT NOT NULL,
              last TEXT,
              last_ms INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY (project, provider)
          );",
    },
    Migration {
        id: "sync/0003-linear-watches-and-docs",
        sql: "CREATE TABLE linear_watches (
              project TEXT NOT NULL,
              issue TEXT NOT NULL,
              key TEXT NOT NULL,
              address TEXT NOT NULL,
              PRIMARY KEY (project, issue, address)
          );
          CREATE TABLE linear_docs (
              project TEXT NOT NULL,
              doc TEXT NOT NULL,
              document TEXT NOT NULL,
              url TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, doc)
          );",
    },
];

/// Seconds between passes, at least.
pub const MIN_INTERVAL_SEC: u32 = 30;

/// What a connection syncs with, without its token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Linear: the team's id.
    pub team: Option<String>,
    /// GitHub: `owner/name`.
    pub repo: Option<String>,
    pub mapping: Mapping,
    /// Seconds between passes (30 at least).
    pub interval_sec: u32,
    /// GitHub: make a review task for each open pull request.
    #[serde(default)]
    pub review_pulls: bool,
    /// Linear: the connection uses the operator's own Linear sign-in, read
    /// at each use, and keeps no token of its own.
    #[serde(default)]
    pub sign_in: bool,
}

/// A stored connection.
#[derive(Debug, Clone)]
pub struct Linked {
    pub project: String,
    pub provider: Provider,
    pub token: String,
    pub settings: Settings,
    pub state: SyncState,
    pub last: Option<Summary>,
    pub last_ms: i64,
}

fn word(provider: Provider) -> &'static str {
    provider.word()
}

fn parse<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, RpcError> {
    serde_json::from_str(text).map_err(|e| RpcError::internal(format!("a sync connection: {e}")))
}

fn json<T: Serialize>(value: &T) -> Result<String, RpcError> {
    serde_json::to_string(value).map_err(|e| RpcError::internal(e.to_string()))
}

pub fn save(
    conn: &Connection,
    project: &str,
    provider: Provider,
    token: &str,
    settings: &Settings,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO sync_connections (project, provider, token, settings, state)
         VALUES (?1, ?2, ?3, ?4, '{}')
         ON CONFLICT (project, provider) DO UPDATE SET token = excluded.token, settings = excluded.settings",
        (project, word(provider), token, json(settings)?),
    )?;
    Ok(())
}

pub fn remove(conn: &Connection, project: &str, provider: Provider) -> Result<bool, RpcError> {
    Ok(conn.execute(
        "DELETE FROM sync_connections WHERE project = ?1 AND provider = ?2",
        (project, word(provider)),
    )? > 0)
}

/// Record a pass's outcome and the state it left.
pub fn finish(conn: &Connection, c: &Linked, summary: &Summary, at: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE sync_connections SET state = ?3, last = ?4, last_ms = ?5 WHERE project = ?1 AND provider = ?2",
        (&c.project, word(c.provider), json(&c.state)?, json(summary)?, at),
    )?;
    Ok(())
}

/// Every connection, or one project's.
pub fn list(conn: &Connection, project: Option<&str>) -> Result<Vec<Linked>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT project, provider, token, settings, state, last, last_ms FROM sync_connections
         WHERE ?1 IS NULL OR project = ?1 ORDER BY project, provider",
    )?;
    let rows = stmt.query_map([project], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (project, provider, token, settings, state, last, last_ms) = row?;
        out.push(Linked {
            project,
            provider: parse(&format!("\"{provider}\""))?,
            token,
            settings: parse(&settings)?,
            state: parse(&state)?,
            last: last.as_deref().map(parse).transpose()?,
            last_ms,
        });
    }
    Ok(out)
}

pub fn one(
    conn: &Connection,
    project: &str,
    provider: Provider,
) -> Result<Option<Linked>, RpcError> {
    Ok(list(conn, Some(project))?
        .into_iter()
        .find(|c| c.provider == provider))
}

/// A session or person watching a Linear issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub issue: String,
    pub key: String,
    pub address: String,
}

pub fn watch(conn: &Connection, project: &str, w: &Watch, stop: bool) -> Result<bool, RpcError> {
    let n = if stop {
        conn.execute(
            "DELETE FROM linear_watches WHERE project = ?1 AND issue = ?2 AND address = ?3",
            (project, &w.issue, &w.address),
        )?
    } else {
        conn.execute(
            "INSERT OR IGNORE INTO linear_watches (project, issue, key, address) VALUES (?1, ?2, ?3, ?4)",
            (project, &w.issue, &w.key, &w.address),
        )?
    };
    Ok(n > 0)
}

pub fn watches(conn: &Connection, project: &str) -> Result<Vec<Watch>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT issue, key, address FROM linear_watches WHERE project = ?1 ORDER BY key, address",
    )?;
    let rows = stmt.query_map([project], |r| {
        Ok(Watch {
            issue: r.get(0)?,
            key: r.get(1)?,
            address: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A doc shared to Linear: the Linear document and its address.
pub fn shared_doc(
    conn: &Connection,
    project: &str,
    doc: &str,
) -> Result<Option<(String, String)>, RpcError> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT document, url FROM linear_docs WHERE project = ?1 AND doc = ?2",
            (project, doc),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn keep_shared_doc(
    conn: &Connection,
    project: &str,
    doc: &str,
    document: &str,
    url: &str,
    at_ms: i64,
) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO linear_docs (project, doc, document, url, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        (project, doc, document, url, at_ms),
    )?;
    Ok(())
}

/// Whether a connection is due a pass at `now`.
pub fn due(last_ms: i64, interval_sec: u32, now: i64) -> bool {
    now - last_ms >= i64::from(interval_sec.max(MIN_INTERVAL_SEC)) * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_due_after_its_interval_and_never_sooner_than_30s() {
        assert!(due(0, 30, 30_000));
        assert!(!due(10_000, 30, 39_999));
        assert!(!due(0, 5, 29_999), "intervals under 30 s are raised to 30");
        assert!(due(0, 300, 300_000));
    }
}
