//! Where docs live. Team docs go through the project's line (`home`'s
//! `Doc` command); personal docs are one library per project in this
//! machine's database and never enter a line. A project whose docs source
//! is a folder keeps its team docs there instead (`folder`). All are decided
//! by the same `docs` rules.

use std::collections::BTreeSet;

use docs::{Library, Scope};
use home::{Ack, Command};
use kernel::Write;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use sequence::Stamp;

use super::types::{DocChangedEvent, DocRemovedEvent, summary};
use crate::methods::project::Project;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "doc/0001-personal",
    sql: "CREATE TABLE personal_docs (
              project TEXT PRIMARY KEY,
              library TEXT NOT NULL
          );",
}];

/// A project's personal docs on this machine.
pub fn personal(conn: &Connection, project: &str) -> Result<Library, RpcError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT library FROM personal_docs WHERE project = ?1",
            [project],
            |r| r.get(0),
        )
        .optional()?;
    text.map_or_else(
        || Ok(Library::default()),
        |t| serde_json::from_str(&t).map_err(|e| RpcError::internal(format!("personal docs: {e}"))),
    )
}

fn store_personal(conn: &Connection, project: &str, lib: &Library) -> Result<(), RpcError> {
    let text = serde_json::to_string(lib).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT INTO personal_docs (project, library) VALUES (?1, ?2)
         ON CONFLICT (project) DO UPDATE SET library = excluded.library",
        (project, text),
    )?;
    Ok(())
}

/// Emit what changed in a library as `doc.changed` and `doc.removed`.
pub fn emit(
    w: &mut Write<'_>,
    project: &str,
    events: Vec<docs::Event>,
    lib: &Library,
) -> Result<(), RpcError> {
    for event in events {
        match event {
            docs::Event::Changed { doc } => {
                if let Some(d) = lib.docs.get(&doc) {
                    w.emit(
                        "doc.changed",
                        &DocChangedEvent {
                            doc: summary(project, d),
                        },
                    )?;
                }
            }
            docs::Event::Removed { doc } => {
                w.emit(
                    "doc.removed",
                    &DocRemovedEvent {
                        project: project.to_owned(),
                        id: doc,
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// The live task ids of a project, for checking link targets.
fn live_tasks(board: &Board, project: &Project) -> Result<BTreeSet<String>, RpcError> {
    board.read_replica(project, |log| {
        Ok(log
            .state()
            .tasks
            .iter()
            .filter(|(_, t)| !t.removed)
            .map(|(id, _)| id.clone())
            .collect())
    })
}

/// Apply one docs op in the scope it belongs to.
pub fn apply(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    scope: Scope,
    (cid, author): (&str, &str),
    op: docs::Op,
) -> Result<docs::Ack, RpcError> {
    if scope == Scope::Personal && crate::methods::caller::is_session(ctx) {
        return Err(crate::methods::caller::personal_refused());
    }
    if scope == Scope::Team
        && let Some(folder) = folder_of(ctx, project)?
    {
        let tasks = live_tasks(board, project)?;
        let known = |kind: &str, id: &str| kind == "task" && tasks.contains(id);
        let stamp = Stamp {
            seq: 0,
            at_ms: kernel::now_ms(),
            actor: author.to_owned(),
            cid: cid.to_owned(),
        };
        return super::folder::apply(ctx.kernel, &folder, &project.id, &stamp, &op, &known);
    }
    if scope == Scope::Team {
        return match board.submit_as(ctx, project, cid, author, &Command::Doc { op })? {
            Ack::Doc(ack) => Ok(ack),
            other => Err(RpcError::internal(format!(
                "a doc op was answered {other:?}"
            ))),
        };
    }
    let tasks = live_tasks(board, project)?;
    ctx.kernel.write(|w| {
        let mut lib = personal(w.conn(), &project.id)?;
        let stamp = Stamp {
            seq: 0,
            at_ms: kernel::now_ms(),
            actor: author.to_owned(),
            cid: cid.to_owned(),
        };
        let known = |kind: &str, id: &str| kind == "task" && tasks.contains(id);
        let (ack, events) = docs::apply(&mut lib, &stamp, &op, &known);
        if !events.is_empty() {
            store_personal(w.conn(), &project.id, &lib)?;
            emit(w, &project.id, events, &lib)?;
        }
        Ok(ack)
    })
}

/// Run `f` on the library of one scope, without copying it.
pub fn read<T>(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    scope: Scope,
    f: impl FnOnce(&Library) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    match scope {
        Scope::Team => match folder_of(ctx, project)? {
            Some(folder) => super::folder::read(ctx.kernel, &folder, &project.id, |lib, _| f(lib)),
            None => board.read_replica(project, |log| f(&log.state().docs)),
        },
        // A session's listings simply leave personal docs out.
        Scope::Personal if crate::methods::caller::is_session(ctx) => f(&Library::default()),
        Scope::Personal => ctx.kernel.read(|conn| f(&personal(conn, &project.id)?)),
    }
}

/// The project's docs folder, when its team docs live in one.
pub fn folder_of(
    ctx: &Ctx<'_>,
    project: &Project,
) -> Result<Option<super::source::Folder>, RpcError> {
    ctx.kernel
        .read(|conn| super::source::folder(conn, &project.id))
}

/// Fill in what git says of the files behind these summaries.
pub fn mark(
    ctx: &Ctx<'_>,
    project: &Project,
    summaries: &mut [super::types::DocSummary],
) -> Result<(), RpcError> {
    if summaries.iter().any(|s| s.file.is_some())
        && let Some(folder) = folder_of(ctx, project)?
    {
        super::git_status::mark(&folder, summaries);
    }
    Ok(())
}

/// Which scope a reference names: `~slug` and personal ids are personal,
/// anything else is the team's.
pub fn locate(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    reference: &str,
) -> Result<Scope, RpcError> {
    let bare = reference.split('#').next().unwrap_or(reference);
    if bare.starts_with('~') {
        return Ok(Scope::Personal);
    }
    if read(board, ctx, project, Scope::Team, |lib| {
        Ok(lib.resolve(bare).is_some())
    })? {
        return Ok(Scope::Team);
    }
    let mine = read(board, ctx, project, Scope::Personal, |lib| {
        Ok(lib.docs.contains_key(bare))
    })?;
    Ok(if mine { Scope::Personal } else { Scope::Team })
}
