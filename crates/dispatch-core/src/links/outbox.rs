//! Changes made here to a linked project, waiting for its home. Kept in the
//! machine database so they survive a restart, and sent in the order made.

use home::Command;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use link::Queued;
use rusqlite::Connection;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "link/0001-outbox",
    sql: "CREATE TABLE outbox (
              seq INTEGER PRIMARY KEY AUTOINCREMENT,
              project TEXT NOT NULL,
              cid TEXT NOT NULL UNIQUE,
              actor TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              command TEXT NOT NULL
          );
          CREATE INDEX outbox_project ON outbox (project, seq);",
}];

fn json_err(e: &serde_json::Error) -> RpcError {
    RpcError::internal(format!("outbox: {e}"))
}

/// The prefix of the ids a sealed line's clear entries are kept under
/// (`clear:<n>`), so none can stand for a device's change.
pub const CLEAR_CID: &str = "clear:";

/// Queue a change for `project`'s home.
pub fn queue(conn: &Connection, project: &str, queued: &Queued) -> Result<(), RpcError> {
    if queued.cid.starts_with(CLEAR_CID) {
        return Err(RpcError::invalid_params(format!(
            "a change's id may not start with `{CLEAR_CID}`"
        )));
    }
    let command = serde_json::to_string(&queued.command).map_err(|e| json_err(&e))?;
    conn.execute(
        "INSERT INTO outbox (project, cid, actor, at_ms, command) VALUES (?1, ?2, ?3, ?4, ?5)",
        (project, &queued.cid, &queued.actor, queued.at_ms, command),
    )?;
    Ok(())
}

/// Every queued change for `project`, oldest first, with its row number.
pub fn pending(conn: &Connection, project: &str) -> Result<Vec<(i64, Queued)>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT seq, cid, actor, at_ms, command FROM outbox WHERE project = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map([project], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, cid, actor, at_ms, command) = row?;
        let command: Command = serde_json::from_str(&command).map_err(|e| json_err(&e))?;
        out.push((
            seq,
            Queued {
                cid,
                actor,
                at_ms,
                command,
            },
        ));
    }
    Ok(out)
}

/// The queued changes alone, for building the local view.
pub fn queued(conn: &Connection, project: &str) -> Result<Vec<Queued>, RpcError> {
    Ok(pending(conn, project)?
        .into_iter()
        .map(|(_, q)| q)
        .collect())
}

/// Drop a change the home has answered. Returns whether it was still queued.
pub fn done(conn: &Connection, seq: i64) -> Result<bool, RpcError> {
    Ok(conn.execute("DELETE FROM outbox WHERE seq = ?1", [seq])? > 0)
}

/// Drop a change whose entry the home's log now brings.
pub fn arrived(conn: &Connection, project: &str, cid: &str) -> Result<(), RpcError> {
    conn.execute(
        "DELETE FROM outbox WHERE project = ?1 AND cid = ?2",
        (project, cid),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn
    }

    fn change(cid: &str) -> Queued {
        Queued {
            cid: cid.into(),
            actor: "human:alice".into(),
            at_ms: 1,
            command: home::Command::Remove { id: "t-1".into() },
        }
    }

    #[test]
    fn a_change_under_a_clear_id_is_never_queued() {
        let conn = board();
        assert!(queue(&conn, "p", &change("clear:3")).is_err());
        queue(&conn, "p", &change("c-1")).unwrap();
        assert_eq!(queued(&conn, "p").unwrap().len(), 1);
    }

    #[test]
    fn a_change_stays_queued_until_its_own_entry_arrives() {
        let conn = board();
        queue(&conn, "p", &change("c-1")).unwrap();
        arrived(&conn, "q", "c-1").unwrap();
        arrived(&conn, "p", "c-2").unwrap();
        assert_eq!(queued(&conn, "p").unwrap().len(), 1);
        arrived(&conn, "p", "c-1").unwrap();
        assert_eq!(queued(&conn, "p").unwrap().len(), 0);
    }
}
