//! The choices, one row per project and server. A row holds only what a
//! person chose: a `NULL` is the default, so nothing changes for a project
//! until someone flips a switch.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, params};

use super::choose::{Choice, Choices};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "runner/0005-connector-choices",
    sql: "CREATE TABLE connector_choices (
              project TEXT NOT NULL,
              name TEXT NOT NULL,
              runs INTEGER,
              overseer INTEGER,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, name)
          );",
}];

/// A project's choices, by server name.
pub fn choices(conn: &Connection, project: &str) -> Result<Choices, RpcError> {
    let mut stmt =
        conn.prepare("SELECT name, runs, overseer FROM connector_choices WHERE project = ?1")?;
    let rows = stmt.query_map([project], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Choice {
                runs: r.get(1)?,
                overseer: r.get(2)?,
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Every project's choices, for an Overseer that serves them all.
pub fn all(conn: &Connection) -> Result<Vec<(String, Choices)>, RpcError> {
    let mut stmt = conn.prepare("SELECT DISTINCT project FROM connector_choices")?;
    let projects: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    projects
        .into_iter()
        .map(|p| Ok((p.clone(), choices(conn, &p)?)))
        .collect()
}

/// Record a choice: each side that is `Some` replaces what was chosen, a
/// `None` keeps it.
pub fn set(
    conn: &Connection,
    project: &str,
    name: &str,
    choice: Choice,
    at_ms: i64,
) -> Result<Choice, RpcError> {
    let was: Choice = conn
        .query_row(
            "SELECT runs, overseer FROM connector_choices WHERE project = ?1 AND name = ?2",
            [project, name],
            |r| {
                Ok(Choice {
                    runs: r.get(0)?,
                    overseer: r.get(1)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default();
    let now = Choice {
        runs: choice.runs.or(was.runs),
        overseer: choice.overseer.or(was.overseer),
    };
    conn.execute(
        "INSERT INTO connector_choices (project, name, runs, overseer, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (project, name) DO UPDATE
         SET runs = excluded.runs, overseer = excluded.overseer, at_ms = excluded.at_ms",
        params![project, name, now.runs, now.overseer, at_ms],
    )?;
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn
    }

    #[test]
    fn a_choice_is_kept_per_project_and_one_side_leaves_the_other() {
        let conn = db();
        assert!(
            choices(&conn, "p1").unwrap().is_empty(),
            "no row is the default"
        );
        let on = Choice {
            runs: Some(true),
            overseer: None,
        };
        set(&conn, "p1", "gh", on, 1).unwrap();
        let off = Choice {
            runs: None,
            overseer: Some(false),
        };
        let now = set(&conn, "p1", "gh", off, 2).unwrap();
        assert_eq!(
            now,
            Choice {
                runs: Some(true),
                overseer: Some(false)
            }
        );
        assert_eq!(choices(&conn, "p1").unwrap()["gh"], now);
        assert!(
            choices(&conn, "p2").unwrap().is_empty(),
            "another project keeps its own"
        );
        set(&conn, "p2", "db", on, 3).unwrap();
        let all = all(&conn).unwrap();
        assert_eq!(all.len(), 2);
    }
}
