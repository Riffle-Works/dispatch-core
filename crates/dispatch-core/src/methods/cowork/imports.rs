//! Past Claude Code chats their person brought into Dispatch. An import is a
//! row in this machine's own database and a private copy of the transcript,
//! because Claude Code deletes its own after a month. It is never part of a
//! project's log, so no teammate and no server hears of it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use terminals::store::State as TerminalState;

use super::transcript::{Chat, chat, find, projects, transcripts, updated};

const MIGRATIONS: &[Migration] = &[Migration {
    id: "cowork/0003-chat-imports",
    sql: "CREATE TABLE chat_imports (
            chat TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            folder TEXT,
            source TEXT NOT NULL,
            updated_ms INTEGER NOT NULL,
            imported_ms INTEGER NOT NULL
          );
          CREATE TABLE chat_terminals (chat TEXT PRIMARY KEY, terminal TEXT NOT NULL);",
}];

/// The most chats one call imports.
const MOST: usize = 500;

/// Imported chats, and the copies kept of them.
#[derive(Debug)]
pub struct Imports {
    pub terminals: Arc<terminals::Terminals>,
    /// Where the copies are: `<dir>/<chat>.jsonl`.
    dir: PathBuf,
    /// One chat is continued at a time, so two clicks start one terminal.
    pub starting: Mutex<()>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportParams {
    /// Chats' ids, from `chat.search`.
    chats: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ForgetParams {
    /// The chat's id.
    chat: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// A chat brought into Dispatch.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    #[serde(flatten)]
    pub chat: Chat,
    /// When it was brought in.
    pub since_ms: i64,
    /// The terminal it is being continued in, while that runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// Its session here, while that is live: the terminal's, or the one the
    /// chat joined as from a program of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ImportList {
    /// Newest first.
    chats: Vec<Imported>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ImportDone {
    /// Each chat asked for that is here now. One already imported is not
    /// imported twice.
    chats: Vec<Imported>,
    /// Ids no chat on this machine has.
    missing: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Forgotten {
    chat: String,
}

/// Imported chats came, went or were continued.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ImportsChanged {
    pub chats: Vec<String>,
}

/// Bring `copy` up to date with `source`, written whole or not at all.
fn keep(source: &Path, copy: &Path) -> std::io::Result<()> {
    if copy.exists() && updated(copy) >= updated(source) {
        return Ok(());
    }
    let part = copy.with_extension("part");
    let _ = std::fs::remove_file(&part);
    std::fs::copy(source, &part)?;
    std::fs::rename(&part, copy)
}

/// Put a copy back where Claude Code had the chat, so it can be resumed.
/// Never over a file that is there.
pub fn restore(copy: &Path, source: &Path) -> std::io::Result<()> {
    if let Some(dir) = source.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(source)?;
    std::io::copy(&mut std::fs::File::open(copy)?, &mut to)?;
    std::fs::set_permissions(source, std::fs::metadata(copy)?.permissions())
}

impl Imports {
    pub fn new(terminals: Arc<terminals::Terminals>, dir: PathBuf) -> Arc<Imports> {
        Arc::new(Imports {
            terminals,
            dir,
            starting: Mutex::default(),
        })
    }

    /// The ids of the imported chats.
    pub fn ids(conn: &Connection) -> Result<HashSet<String>, RpcError> {
        let mut stmt = conn.prepare("SELECT chat FROM chat_imports")?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    /// Where Claude Code had an imported chat's transcript.
    pub fn source(conn: &Connection, id: &str) -> Result<Option<PathBuf>, RpcError> {
        Ok(conn
            .query_row(
                "SELECT source FROM chat_imports WHERE chat = ?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from))
    }

    pub fn copy_of(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.jsonl"))
    }

    /// Where a chat's transcript is: Claude Code's own, else for an imported
    /// one the copy. An id is only made a path once it is known to be one.
    pub fn locate(&self, root: &Path, id: &str, imported: bool) -> Option<(PathBuf, i64)> {
        find(root, id).or_else(|| {
            let copy = self.copy_of(id);
            (imported && copy.is_file()).then(|| {
                let at = updated(&copy);
                (copy, at)
            })
        })
    }

    /// The live terminal a chat is continued in.
    pub fn live(conn: &Connection, id: &str) -> Result<Option<String>, RpcError> {
        let terminal: Option<String> = conn
            .query_row(
                "SELECT terminal FROM chat_terminals WHERE chat = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(terminal) = terminal else {
            return Ok(None);
        };
        let t = terminals::store::get(conn, &terminal)?;
        Ok(t.filter(|t| t.state != TerminalState::Ended).map(|t| t.id))
    }

    fn import(&self, ctx: &Ctx<'_>, ids: &[String]) -> Result<ImportDone, RpcError> {
        if ids.is_empty() || ids.len() > MOST {
            return Err(RpcError::invalid_params(format!(
                "chats: 1 to {MOST} at a time"
            )));
        }
        let here: HashMap<String, (PathBuf, i64)> = transcripts(&projects()?)
            .into_iter()
            .rev()
            .filter_map(|(p, at)| Some((p.file_stem()?.to_str()?.to_owned(), (p, at))))
            .collect();
        let already = ctx.kernel.read(Self::ids)?;
        crate::platform::make_private_dir(&self.dir)
            .map_err(|e| RpcError::internal(format!("make a folder for the copies: {e}")))?;
        let (mut found, mut missing) = (Vec::new(), Vec::new());
        for id in ids {
            let read = here
                .get(id)
                .and_then(|(path, at)| Some((path, chat(path, *at)?)));
            let Some((path, chat)) = read else {
                if !already.contains(id) {
                    missing.push(id.clone());
                }
                continue;
            };
            keep(path, &self.copy_of(id))
                .map_err(|e| RpcError::internal(format!("copy the chat `{id}`: {e}")))?;
            found.push((path, chat));
        }
        ctx.kernel.write(|w| {
            for (path, c) in &found {
                w.conn().execute(
                    "INSERT INTO chat_imports
                       (chat, title, folder, source, updated_ms, imported_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(chat) DO UPDATE SET title = excluded.title,
                       folder = excluded.folder, source = excluded.source,
                       updated_ms = excluded.updated_ms",
                    rusqlite::params![
                        c.id,
                        c.title,
                        c.folder,
                        path.to_string_lossy(),
                        c.updated_at_ms,
                        kernel::now_ms()
                    ],
                )?;
            }
            let chats = found.iter().map(|(_, c)| c.id.clone()).collect();
            w.emit("chat.importsChanged", &ImportsChanged { chats })?;
            Ok(())
        })?;
        let asked: HashSet<&String> = ids.iter().collect();
        let mut chats = ctx.kernel.read(Self::rows)?;
        chats.retain(|c| asked.contains(&c.chat.id));
        Ok(ImportDone { chats, missing })
    }

    /// The imports as last seen, newest first.
    fn rows(conn: &Connection) -> Result<Vec<Imported>, RpcError> {
        let mut stmt = conn.prepare(
            "SELECT chat, title, folder, updated_ms, imported_ms FROM chat_imports
             ORDER BY updated_ms DESC, chat",
        )?;
        let mut all: Vec<Imported> = stmt
            .query_map([], |r| {
                Ok(Imported {
                    chat: Chat {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        folder: r.get(2)?,
                        updated_at_ms: r.get(3)?,
                        snippet: None,
                        imported: true,
                        scripted: false,
                    },
                    since_ms: r.get(4)?,
                    terminal: None,
                    session: None,
                })
            })?
            .collect::<Result<_, _>>()?;
        for c in &mut all {
            c.terminal = Self::live(conn, &c.chat.id)?;
            c.session = match &c.terminal {
                Some(t) => Some(t.clone()),
                None => sessions::store::live_by_key(conn, &sessions::tokens::hash(&c.chat.id))?,
            };
        }
        Ok(all)
    }

    /// The imports as they stand: one said more in since is read again, and
    /// its copy brought up to date. A failed copy leaves the last one.
    fn list(&self, ctx: &Ctx<'_>) -> Result<ImportList, RpcError> {
        let known = ctx.kernel.read(Self::rows)?;
        if known.is_empty() {
            return Ok(ImportList { chats: known });
        }
        let seen: HashMap<&str, i64> = known
            .iter()
            .map(|c| (c.chat.id.as_str(), c.chat.updated_at_ms))
            .collect();
        let mut done = HashSet::new();
        let newer: Vec<(PathBuf, Chat)> = transcripts(&projects()?)
            .into_iter()
            .filter_map(|(path, at)| {
                let id = path.file_stem()?.to_str()?.to_owned();
                let before = *seen.get(id.as_str())?;
                // Newest first: a second file of one id is an older copy.
                if !done.insert(id) || at <= before {
                    return None;
                }
                let chat = chat(&path, at)?;
                Some((path, chat))
            })
            .collect();
        if newer.is_empty() {
            return Ok(ImportList { chats: known });
        }
        for (path, c) in &newer {
            if let Err(e) = keep(path, &self.copy_of(&c.id)) {
                eprintln!("chats: copy {}: {e}", c.id);
            }
        }
        ctx.kernel.write(|w| {
            for (path, c) in &newer {
                w.conn().execute(
                    "UPDATE chat_imports SET title = ?2, folder = ?3, source = ?4, updated_ms = ?5
                     WHERE chat = ?1",
                    rusqlite::params![
                        c.id,
                        c.title,
                        c.folder,
                        path.to_string_lossy(),
                        c.updated_at_ms
                    ],
                )?;
            }
            Ok(())
        })?;
        Ok(ImportList {
            chats: ctx.kernel.read(Self::rows)?,
        })
    }

    fn forget(&self, ctx: &Ctx<'_>, id: &str) -> Result<Forgotten, RpcError> {
        let source = ctx
            .kernel
            .read(|c| Self::source(c, id))?
            .ok_or_else(|| RpcError::not_found(format!("no imported chat `{id}`")))?;
        // The row said the id is one: only now is it a path. Where only the
        // copy is left it goes back to Claude Code, so nothing is lost.
        let copy = self.copy_of(id);
        if copy.is_file() && find(&projects()?, id).is_none() {
            restore(&copy, &source).map_err(|e| {
                RpcError::internal(format!("put the chat back for Claude Code: {e}"))
            })?;
        }
        ctx.kernel.write(|w| {
            w.conn()
                .execute("DELETE FROM chat_imports WHERE chat = ?1", [id])?;
            let chats = vec![id.to_owned()];
            w.emit("chat.importsChanged", &ImportsChanged { chats })?;
            Ok(())
        })?;
        let _ = std::fs::remove_file(copy);
        Ok(Forgotten { chat: id.into() })
    }
}

pub(super) fn register(table: &mut MethodTable, imports: &Arc<Imports>) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<ImportsChanged>(
        "chat.importsChanged",
        "Imported chats came, went or were continued.",
        "Nothing in the snapshot changes; `chat.imported` has them.",
    ));
    let i = imports.clone();
    table.add(
        method(
            "chat.import",
            "Bring past Claude Code chats into Dispatch, to read and carry on here.\n\n\
             They stay on this machine: nothing of them is shared with a team. Dispatch keeps \
             a copy, because Claude Code deletes its own after 30 days. A chat already here \
             is not imported twice.",
            move |ctx, p: ImportParams| kernel::blocking(|| i.import(ctx, &p.chats)),
        )
        .positional(&["chats"]),
    );
    let i = imports.clone();
    table.add(method(
        "chat.imported",
        "The Claude Code chats brought into Dispatch, the latest first.",
        move |ctx, _: NoParams| kernel::blocking(|| i.list(ctx)),
    ));
    let i = imports.clone();
    table.add(
        method(
            "chat.forget",
            "Take an imported chat out of Dispatch. Claude Code still has it.",
            move |ctx, p: ForgetParams| i.forget(ctx, &p.chat),
        )
        .positional(&["chat"]),
    );
}
