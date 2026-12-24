//! Where a project's team docs live: in the core (its line, the default) or
//! in a folder of a repo, this project's or another registered project's.
//! The choice is this machine's, like the project registry it points into.

use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::project::{self, Project};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "doc/0002-sources",
        sql: "CREATE TABLE doc_sources (
              project TEXT PRIMARY KEY,
              repo_project TEXT NOT NULL,
              folder TEXT NOT NULL
          );
          CREATE TABLE folder_docs (
              project TEXT PRIMARY KEY,
              library TEXT NOT NULL
          );",
    },
    // Set when a person chooses the folder, cleared once it has been read:
    // that one read is taken as it is, unreviewed text or not.
    Migration {
        id: "doc/0003-first-read",
        sql: "ALTER TABLE doc_sources ADD COLUMN first_read INTEGER NOT NULL DEFAULT 0;",
    },
];

/// Where docs live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The core keeps them, in the project's line.
    Core,
    /// Markdown files in a folder of a repo.
    Folder,
}

/// A project's docs source as stored: the project whose repo holds the
/// folder, and the folder relative to that repo's top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub repo_project: String,
    pub folder: String,
}

/// A folder source, found on disk.
#[derive(Debug, Clone)]
pub struct Folder {
    pub stored: Stored,
    /// The repo's top level (or the project's folder outside a repo),
    /// symlinks resolved.
    pub repo: PathBuf,
    /// The docs folder, symlinks resolved, inside `repo`.
    pub root: PathBuf,
}

impl Folder {
    /// A path relative to the docs folder as the repo names it.
    pub fn in_repo(&self, rel: &str) -> String {
        format!("{}/{rel}", self.stored.folder.trim_end_matches('/'))
    }
}

pub fn stored(conn: &Connection, project: &str) -> Result<Option<Stored>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT repo_project, folder FROM doc_sources WHERE project = ?1",
            [project],
            |r| {
                Ok(Stored {
                    repo_project: r.get(0)?,
                    folder: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn store(conn: &Connection, project: &str, s: Option<&Stored>) -> Result<(), RpcError> {
    match s {
        None => conn.execute("DELETE FROM doc_sources WHERE project = ?1", [project])?,
        Some(s) => conn.execute(
            "INSERT INTO doc_sources (project, repo_project, folder, first_read)
             VALUES (?1, ?2, ?3, 1)
             ON CONFLICT (project) DO UPDATE SET repo_project = excluded.repo_project,
                 folder = excluded.folder, first_read = 1",
            (project, &s.repo_project, &s.folder),
        )?,
    };
    Ok(())
}

/// Whether the folder's next read is the first since a person chose it.
pub fn first_read(conn: &Connection, project: &str) -> Result<bool, RpcError> {
    Ok(conn
        .query_row(
            "SELECT first_read FROM doc_sources WHERE project = ?1",
            [project],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some_and(|f| f != 0))
}

/// The first read is done: later reads find text nobody reviewed.
pub fn read_once(conn: &Connection, project: &str) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE doc_sources SET first_read = 0 WHERE project = ?1",
        [project],
    )?;
    Ok(())
}

/// The top of the repo a project is in, or its folder outside one.
fn repo_top(p: &Project) -> PathBuf {
    PathBuf::from(p.repo.as_deref().unwrap_or(&p.path))
}

/// Find a stored source on disk. Refused when the folder is not there, is
/// not a folder, or resolves outside its repo (a symlink out).
pub fn locate(conn: &Connection, s: &Stored) -> Result<Folder, RpcError> {
    let owner = project::find(conn, &s.repo_project)?.ok_or_else(|| {
        RpcError::not_found(format!(
            "the project `{}` that holds the docs is not registered here",
            s.repo_project
        ))
        .hint("Run `dispatch-core doc source set` to choose again.")
    })?;
    let repo = canonical(&repo_top(&owner))?;
    let root = inside(&repo, &s.folder)?;
    Ok(Folder {
        stored: s.clone(),
        repo,
        root,
    })
}

fn canonical(path: &Path) -> Result<PathBuf, RpcError> {
    crate::platform::canonical(path)
        .map_err(|e| RpcError::not_found(format!("{}: {e}", path.display())))
}

/// `folder` under `repo`, which must resolve inside it and be a folder.
pub fn inside(repo: &Path, folder: &str) -> Result<PathBuf, RpcError> {
    docs::folder::check_folder(folder).map_err(RpcError::invalid_params)?;
    let joined = repo.join(folder.trim_end_matches('/'));
    let root = crate::platform::canonical(&joined).map_err(|e| {
        RpcError::not_found(format!("the docs folder `{folder}` is not there: {e}"))
    })?;
    if !root.starts_with(repo) {
        return Err(RpcError::invalid_params(format!(
            "`{folder}` leads outside the repo, to {}",
            root.display()
        )));
    }
    if !root.is_dir() {
        return Err(RpcError::invalid_params(format!(
            "`{folder}` is not a folder"
        )));
    }
    Ok(root)
}

/// A project's folder source, if it has one.
pub fn folder(conn: &Connection, project: &str) -> Result<Option<Folder>, RpcError> {
    stored(conn, project)?.map(|s| locate(conn, &s)).transpose()
}

/// Make the folder a new source names, when it is missing: each part that
/// exists must be a real folder (no symlinks), inside the repo.
pub fn make(repo: &Path, folder: &str) -> Result<PathBuf, RpcError> {
    docs::folder::check_folder(folder).map_err(RpcError::invalid_params)?;
    let mut at = repo.to_path_buf();
    for part in folder.trim_end_matches('/').split('/') {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                // A link may point back inside; `inside` decides.
                return inside(repo, folder);
            }
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(RpcError::invalid_params(format!(
                    "{} is a file, not a folder",
                    at.display()
                )));
            }
            Err(_) => std::fs::create_dir(&at)
                .map_err(|e| RpcError::internal(format!("make {}: {e}", at.display())))?,
        }
    }
    inside(repo, folder)
}

/// The project a source names: this one, or another by id, name or path.
pub fn owner(conn: &Connection, this: &Project, from: Option<&str>) -> Result<Project, RpcError> {
    match from {
        None => Ok(this.clone()),
        Some(key) => project::resolve(conn, key),
    }
}

/// The repo top a project's docs folder is named against.
pub fn top_of(p: &Project) -> Result<PathBuf, RpcError> {
    canonical(&repo_top(p))
}
