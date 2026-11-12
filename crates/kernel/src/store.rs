//! The machine database: SQLite with versioned migrations.
//!
//! Each module brings its own migrations, identified by a stable id such as
//! `kernel/0001-events`. The database records which ids it has applied. A
//! database that holds an id this build does not know, or whose format stamp
//! is newer, was written by a newer build: it is refused, never downgraded.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::rpc::{ErrorKind, RpcError};

/// The layout of the bookkeeping itself (the `_migrations` table), stored in
/// `PRAGMA user_version`. It changes only if that table ever has to change.
pub const FORMAT: i64 = 1;

/// One schema change. Its id never changes once released.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub id: &'static str,
    pub sql: &'static str,
}

/// An open database with every known migration applied.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
}

impl From<rusqlite::Error> for RpcError {
    fn from(err: rusqlite::Error) -> Self {
        RpcError::internal(format!("store: {err}"))
    }
}

fn incompatible(message: String) -> RpcError {
    RpcError::new(ErrorKind::Incompatible, message)
}

impl Store {
    /// Open (creating if needed) the database at `path`.
    pub fn open(path: &Path, migrations: &[Migration]) -> Result<Store, RpcError> {
        let conn = Connection::open(path)
            .map_err(|err| RpcError::internal(format!("open {}: {err}", path.display())))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // With WAL, NORMAL never corrupts the database; a power cut can lose
        // the last commits, not tear one. FULL costs an fsync per command.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::prepare(conn, migrations)
    }

    /// An in-memory database, for tests and for deciding code.
    pub fn open_in_memory(migrations: &[Migration]) -> Result<Store, RpcError> {
        Self::prepare(Connection::open_in_memory()?, migrations)
    }

    fn prepare(mut conn: Connection, migrations: &[Migration]) -> Result<Store, RpcError> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        check_unique(migrations);

        let format: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if format > FORMAT {
            return Err(incompatible(format!(
                "the database has format {format}; this build reads up to {FORMAT}"
            )));
        }
        if format == 0 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS _migrations (
                     id TEXT PRIMARY KEY,
                     applied_at_ms INTEGER NOT NULL
                 );",
            )?;
            conn.pragma_update(None, "user_version", FORMAT)?;
        }

        let applied = applied_ids(&conn)?;
        let known: HashSet<&str> = migrations.iter().map(|m| m.id).collect();
        if let Some(unknown) = applied.iter().find(|id| !known.contains(id.as_str())) {
            return Err(incompatible(format!(
                "the database has migration `{unknown}`, which this build does not know"
            )));
        }

        for migration in migrations.iter().filter(|m| !applied.contains(m.id)) {
            let tx = conn.transaction()?;
            tx.execute_batch(migration.sql)
                .map_err(|err| RpcError::internal(format!("migration {}: {err}", migration.id)))?;
            tx.execute(
                "INSERT INTO _migrations (id, applied_at_ms) VALUES (?1, ?2)",
                (migration.id, crate::now_ms()),
            )?;
            tx.commit()?;
        }
        Ok(Store { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// The ids of the migrations this database has applied.
    pub fn applied(&self) -> Result<HashSet<String>, RpcError> {
        applied_ids(&self.conn)
    }
}

fn applied_ids(conn: &Connection) -> Result<HashSet<String>, RpcError> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = '_migrations'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(HashSet::new());
    }
    let mut stmt = conn.prepare("SELECT id FROM _migrations")?;
    let ids = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Two migrations with one id is a programming error.
fn check_unique(migrations: &[Migration]) {
    let mut seen = HashSet::new();
    for m in migrations {
        assert!(seen.insert(m.id), "migration `{}` declared twice", m.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Migration = Migration {
        id: "test/0001",
        sql: "CREATE TABLE a (x INTEGER);",
    };
    const TWO: Migration = Migration {
        id: "test/0002",
        sql: "CREATE TABLE b (y INTEGER);",
    };

    fn scratch() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machine.db");
        (dir, path)
    }

    #[test]
    fn migrations_apply_once_and_later_ones_apply_on_reopen() {
        let (_dir, path) = scratch();
        let store = Store::open(&path, &[ONE]).unwrap();
        store
            .conn()
            .execute("INSERT INTO a VALUES (1)", [])
            .unwrap();
        drop(store);
        let store = Store::open(&path, &[ONE, TWO]).unwrap();
        let count: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM a", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "the first migration did not run again");
        assert_eq!(store.applied().unwrap().len(), 2);
    }

    #[test]
    fn a_database_stamped_with_a_higher_format_is_refused_not_downgraded() {
        let (_dir, path) = scratch();
        drop(Store::open(&path, &[ONE]).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", FORMAT + 1)
            .unwrap();
        drop(conn);

        let err = Store::open(&path, &[ONE]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Incompatible);
        let conn = Connection::open(&path).unwrap();
        let format: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(format, FORMAT + 1, "the stamp was left alone");
    }

    #[test]
    fn a_database_with_a_migration_from_a_newer_build_is_refused() {
        let (_dir, path) = scratch();
        drop(Store::open(&path, &[ONE, TWO]).unwrap());
        let err = Store::open(&path, &[ONE]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Incompatible);
        assert!(err.message.contains("test/0002"), "{}", err.message);
    }

    #[test]
    #[should_panic(expected = "declared twice")]
    fn duplicate_migration_ids_are_a_programming_error() {
        let _ = Store::open_in_memory(&[ONE, ONE]);
    }
}
