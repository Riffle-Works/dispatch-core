//! Where memory lives. Team memory goes through the project's line
//! (`home`'s `Memory` command); personal memory is one shelf in this
//! machine's database and never enters a line. When each entry was last
//! recalled into a prompt is this machine's own knowledge too.

use std::collections::HashMap;

use home::{Ack, Command};
use kernel::Write;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use memory::decay::decay;
use memory::{Entry, Scope, Shelf};
use rusqlite::{Connection, OptionalExtension};
use sequence::Stamp;

use super::place::Place;
use super::types::{EntryView, MemoryChangedEvent, ProposalEvent};
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "memory/0001-personal",
    sql: "CREATE TABLE personal_memory (
              id INTEGER PRIMARY KEY CHECK (id = 1),
              shelf TEXT NOT NULL
          );
          CREATE TABLE memory_recalls (
              entry TEXT PRIMARY KEY,
              last_ms INTEGER NOT NULL,
              count INTEGER NOT NULL
          );",
}];

/// This machine's personal memory.
pub fn personal(conn: &Connection) -> Result<Shelf, RpcError> {
    let text: Option<String> = conn
        .query_row("SELECT shelf FROM personal_memory WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    text.map_or_else(
        || Ok(Shelf::default()),
        |t| {
            serde_json::from_str(&t)
                .map_err(|e| RpcError::internal(format!("personal memory: {e}")))
        },
    )
}

fn store_personal(conn: &Connection, shelf: &Shelf) -> Result<(), RpcError> {
    let text = serde_json::to_string(shelf).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT INTO personal_memory (id, shelf) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET shelf = excluded.shelf",
        [text],
    )?;
    Ok(())
}

/// When each entry was last recalled into a prompt or read.
pub fn recalls(conn: &Connection) -> Result<HashMap<String, i64>, RpcError> {
    let mut stmt = conn.prepare("SELECT entry, last_ms FROM memory_recalls")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Note that these entries were used now.
pub fn recall(conn: &Connection, ids: &[String], now: i64) -> Result<(), RpcError> {
    for id in ids {
        conn.execute(
            "INSERT INTO memory_recalls (entry, last_ms, count) VALUES (?1, ?2, 1)
             ON CONFLICT (entry) DO UPDATE SET last_ms = excluded.last_ms, count = count + 1",
            (id, now),
        )?;
    }
    Ok(())
}

/// An entry's view at `now`.
pub fn view(
    project: Option<&str>,
    e: &Entry,
    recalled: &HashMap<String, i64>,
    now: i64,
) -> EntryView {
    let last_use = last_use(e, recalled);
    EntryView {
        project: match e.scope {
            Scope::Team => project.map(str::to_owned),
            Scope::Personal => e.project.clone(),
        },
        entry: e.clone(),
        decay: decay(e, last_use, now),
    }
}

pub fn last_use(e: &Entry, recalled: &HashMap<String, i64>) -> i64 {
    recalled.get(&e.id).copied().unwrap_or(0).max(e.updated_ms)
}

/// Emit what changed as `memory.changed` and `memory.proposal`.
pub fn emit(
    w: &mut Write<'_>,
    project: Option<&str>,
    events: Vec<memory::Event>,
    shelf: &Shelf,
) -> Result<(), RpcError> {
    for event in events {
        match event {
            memory::Event::Entry { id } => {
                if let Some(e) = shelf.entries.get(&id) {
                    let project = match e.scope {
                        Scope::Team => project.map(str::to_owned),
                        Scope::Personal => e.project.clone(),
                    };
                    w.emit(
                        "memory.changed",
                        &MemoryChangedEvent {
                            project,
                            entry: e.clone(),
                        },
                    )?;
                }
            }
            memory::Event::Proposal { id } => {
                if let (Some(p), Some(project)) = (shelf.proposals.get(&id), project) {
                    w.emit(
                        "memory.proposal",
                        &ProposalEvent {
                            project: project.to_owned(),
                            proposal: p.clone(),
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// Apply one memory op in the scope it belongs to.
pub fn apply(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    scope: Scope,
    (cid, author): (&str, &str),
    op: memory::Op,
) -> Result<memory::Ack, RpcError> {
    if scope == Scope::Personal && !place.personal() {
        return Err(crate::methods::caller::personal_refused());
    }
    if scope == Scope::Team {
        return match board.submit_as(ctx, place.team()?, cid, author, &Command::Memory { op })? {
            Ack::Memory(ack) => Ok(ack),
            other => Err(RpcError::internal(format!(
                "a memory op was answered {other:?}"
            ))),
        };
    }
    ctx.kernel.write(|w| {
        let mut shelf = personal(w.conn())?;
        let stamp = Stamp {
            seq: 0,
            at_ms: kernel::now_ms(),
            actor: author.to_owned(),
            cid: cid.to_owned(),
        };
        let (ack, events) = memory::apply(&mut shelf, &stamp, &op);
        if !events.is_empty() {
            store_personal(w.conn(), &shelf)?;
            emit(w, place.id(), events, &shelf)?;
        }
        Ok(ack)
    })
}

/// Every entry a place sees: its project's team memory and this machine's
/// personal entries for it (or for every project).
pub fn entries(board: &Board, ctx: &Ctx<'_>, place: &Place) -> Result<Vec<Entry>, RpcError> {
    let mut all: Vec<Entry> = match &place.project {
        Some(project) => board.look(ctx, project, |shown| {
            Ok(shown.memory.entries.values().cloned().collect())
        })?,
        None => Vec::new(),
    };
    if !place.personal() {
        return Ok(all);
    }
    let mine = ctx.kernel.read(personal)?;
    all.extend(mine.entries.into_values().filter(|e| place.sees(e)));
    Ok(all)
}

/// Which scope an entry reference names.
pub fn locate(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    reference: &str,
) -> Result<Scope, RpcError> {
    let team = match &place.project {
        Some(project) => board.look(ctx, project, |shown| {
            Ok(shown.memory.resolve(reference).is_some())
        })?,
        None => false,
    };
    if team {
        return Ok(Scope::Team);
    }
    if !place.personal() {
        return Err(RpcError::not_found(format!(
            "no memory entry `{reference}`"
        )));
    }
    // An Overseer's place holds only some of them; the operator names any.
    let sees = |e: &Entry| place.overseer.is_none() || place.sees(e);
    let mine = ctx
        .kernel
        .read(|conn| Ok(personal(conn)?.resolve(reference).is_some_and(sees)))?;
    if mine {
        Ok(Scope::Personal)
    } else {
        Err(
            RpcError::not_found(format!("no memory entry `{reference}`"))
                .hint("Run `dispatch-core memory search <words>`."),
        )
    }
}
