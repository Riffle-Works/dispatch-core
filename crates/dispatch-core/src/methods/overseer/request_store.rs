//! Where task requests are kept, and which of them wait on the Overseer.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};

use super::flag::Waiting;
use super::request::{self, REQUEST_SOURCE, Request, state};
use super::words::one_line;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0011-task-requests",
    sql: "CREATE TABLE overseer_requests (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              project TEXT NOT NULL,
              sender TEXT NOT NULL,
              message TEXT NOT NULL,
              wanted TEXT NOT NULL,
              state TEXT NOT NULL,
              task TEXT,
              action TEXT,
              outcome TEXT,
              at_ms INTEGER NOT NULL,
              updated_at_ms INTEGER NOT NULL
          );",
}];

const COLUMNS: &str =
    "id, project, sender, message, wanted, state, task, action, outcome, at_ms, updated_at_ms";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Request> {
    let wanted: String = r.get(4)?;
    let wanted = serde_json::from_str(&wanted).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Request {
        id: r.get(0)?,
        project: r.get(1)?,
        from: r.get(2)?,
        message: r.get(3)?,
        source: REQUEST_SOURCE.into(),
        wanted,
        state: r.get(5)?,
        task: r.get(6)?,
        action: r.get(7)?,
        outcome: r.get(8)?,
        at_ms: r.get(9)?,
        updated_at_ms: r.get(10)?,
    })
}

pub fn list(conn: &Connection, only: Option<&str>) -> Result<Vec<Request>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM overseer_requests WHERE ?1 IS NULL OR state = ?1 ORDER BY n"
    ))?;
    let rows = stmt.query_map([only], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get(conn: &Connection, id: &str) -> Result<Request, RpcError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM overseer_requests WHERE id = ?1"),
        [id],
        row,
    )
    .optional()?
    .ok_or_else(|| {
        RpcError::not_found(format!("no task request `{}`", one_line(id, 40)))
            .hint("`overseer.requests` lists them.")
    })
}

/// The requests waiting on the Overseer, as things waiting: each pending
/// one nobody has answered in its thread some other way.
pub fn waiting(conn: &Connection) -> Result<Vec<Waiting>, RpcError> {
    let mut out = Vec::new();
    for r in list(conn, Some(state::PENDING))? {
        if messages::store::answer_to(conn, &r.message)?.is_none() {
            out.push(request::waiting(&r));
        }
    }
    Ok(out)
}
