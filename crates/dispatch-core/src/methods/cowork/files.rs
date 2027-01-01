//! Files an agent hands its person: a report, a screenshot, a build. The
//! core keeps where each is, not a copy, and the app opens it in Quick Look
//! or shows it in Finder. It is never run.

use std::path::Path;
use terminals::platform::Canonical as _;

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MIGRATIONS: &[Migration] = &[Migration {
    id: "cowork/0002-session-files",
    sql: "CREATE TABLE session_files (
            session TEXT NOT NULL,
            path TEXT NOT NULL,
            note TEXT,
            shared_ms INTEGER NOT NULL,
            PRIMARY KEY (session, path)
          );",
}];

const MAX_NOTE: usize = 200;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShareParams {
    /// The file's absolute path on this machine.
    path: String,
    /// One line on what it is.
    note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListParams {
    session: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SharedFile {
    path: String,
    /// Its file name.
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    shared_at_ms: i64,
    /// Whether it is still there.
    exists: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct FileList {
    /// Newest first.
    files: Vec<SharedFile>,
}

/// A session's agent handed its person a file.
#[derive(Debug, Serialize, JsonSchema)]
struct FileShared {
    session: String,
    file: SharedFile,
}

fn file(path: String, note: Option<String>, shared_at_ms: i64) -> SharedFile {
    let p = Path::new(&path);
    SharedFile {
        name: p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        exists: p.is_file(),
        path,
        note,
        shared_at_ms,
    }
}

fn share(ctx: &Ctx<'_>, p: ShareParams) -> Result<SharedFile, RpcError> {
    let session = super::own(ctx)?;
    if !Path::new(&p.path).is_absolute() {
        return Err(RpcError::invalid_params("path: give an absolute path"));
    }
    let real = Path::new(&p.path)
        .canonical()
        .ok()
        .filter(|r| r.is_file())
        .ok_or_else(|| RpcError::not_found(format!("no file at {}", p.path)))?;
    let note = p
        .note
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty());
    if note
        .as_ref()
        .is_some_and(|n| n.contains('\n') || n.chars().count() > MAX_NOTE)
    {
        return Err(RpcError::invalid_params(format!(
            "note: one line of at most {MAX_NOTE} characters"
        )));
    }
    let shared = file(real.to_string_lossy().into_owned(), note, kernel::now_ms());
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO session_files (session, path, note, shared_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session, path) DO UPDATE SET note = excluded.note,
               shared_ms = excluded.shared_ms",
            rusqlite::params![session, shared.path, shared.note, shared.shared_at_ms],
        )?;
        w.emit(
            "session.fileShared",
            &FileShared {
                session: session.clone(),
                file: shared.clone(),
            },
        )?;
        Ok(())
    })?;
    Ok(shared)
}

fn list(ctx: &Ctx<'_>, p: &ListParams) -> Result<FileList, RpcError> {
    let rows: Vec<(String, Option<String>, i64)> = ctx.kernel.read(|c| {
        let mut stmt = c.prepare(
            "SELECT path, note, shared_ms FROM session_files WHERE session = ?1
             ORDER BY shared_ms DESC, path",
        )?;
        let rows = stmt.query_map([&p.session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    Ok(FileList {
        files: rows.into_iter().map(|(p, n, at)| file(p, n, at)).collect(),
    })
}

pub(super) fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<FileShared>(
        "session.fileShared",
        "A session's agent handed its person a file.",
        "Nothing in the snapshot changes; `session.files` has it.",
    ));
    table.add(
        method(
            "session.shareFile",
            "Hand your person a file you made (a report, a screenshot, a build): it shows on \
             your session's page, where they can open it. Share what they asked for, not \
             working files.",
            share,
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "session.files",
            "The files a session's agent handed its person.",
            |ctx, p: ListParams| list(ctx, &p),
        )
        .positional(&["session"]),
    );
}
