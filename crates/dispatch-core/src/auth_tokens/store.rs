//! Personal API tokens in the machine database: only each token's hash is
//! kept, never the token.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::Serialize;

use super::scope::Scope;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "auth_tokens/0001-tokens",
    sql: "CREATE TABLE api_tokens (
              id INTEGER PRIMARY KEY,
              name TEXT NOT NULL,
              hash TEXT NOT NULL UNIQUE,
              scope TEXT NOT NULL,
              created_ms INTEGER NOT NULL,
              expires_ms INTEGER,
              revoked_ms INTEGER,
              used_ms INTEGER
          );",
}];

/// A token as `token.list` shows it: never its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: i64,
    pub name: String,
    pub scope: Scope,
    pub created_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_ms: Option<i64>,
    /// When it last proved itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_ms: Option<i64>,
}

impl TokenInfo {
    /// Whether it may act at `now`: not revoked, not expired.
    pub fn live(&self, now: i64) -> bool {
        self.revoked_ms.is_none() && self.expires_ms.is_none_or(|e| now < e)
    }
}

const COLUMNS: &str = "id, name, scope, created_ms, expires_ms, revoked_ms, used_ms";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TokenInfo> {
    let scope: String = r.get(2)?;
    Ok(TokenInfo {
        id: r.get(0)?,
        name: r.get(1)?,
        scope: Scope::parse(&scope).unwrap_or(Scope::Read),
        created_ms: r.get(3)?,
        expires_ms: r.get(4)?,
        revoked_ms: r.get(5)?,
        used_ms: r.get(6)?,
    })
}

pub fn insert(
    conn: &Connection,
    name: &str,
    hash: &str,
    scope: Scope,
    now: i64,
    expires_ms: Option<i64>,
) -> Result<TokenInfo, RpcError> {
    conn.execute(
        "INSERT INTO api_tokens (name, hash, scope, created_ms, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![name, hash, scope.as_str(), now, expires_ms],
    )?;
    one(conn, conn.last_insert_rowid())?.ok_or_else(|| RpcError::internal("token not kept"))
}

pub fn one(conn: &Connection, id: i64) -> Result<Option<TokenInfo>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM api_tokens WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

pub fn by_hash(conn: &Connection, hash: &str) -> Result<Option<TokenInfo>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM api_tokens WHERE hash = ?1"),
            [hash],
            row,
        )
        .optional()?)
}

pub fn list(conn: &Connection) -> Result<Vec<TokenInfo>, RpcError> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM api_tokens ORDER BY id"))?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Mark it revoked; whether there was a live one.
pub fn revoke(conn: &Connection, id: i64, now: i64) -> Result<bool, RpcError> {
    let n = conn.execute(
        "UPDATE api_tokens SET revoked_ms = ?2 WHERE id = ?1 AND revoked_ms IS NULL",
        rusqlite::params![id, now],
    )?;
    Ok(n > 0)
}

pub fn used(conn: &Connection, id: i64, now: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE api_tokens SET used_ms = ?2 WHERE id = ?1",
        rusqlite::params![id, now],
    )?;
    Ok(())
}
