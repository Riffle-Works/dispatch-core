//! What a session's page shows beside its terminal, as Claude's own app
//! does: the agent's task list (`plan`), the files it hands its person
//! (`files`), the pull request of its branch (`pull`), the browser it drives
//! in the app's Browser pane (`browser`), and the person's past Claude Code
//! chats (`chats`), which they can bring in (`imports`) and carry on
//! (`resume`).

mod browser;
mod chat_text;
mod chats;
mod files;
mod imports;
mod plan;
mod pull;
mod pull_read;
mod resume;
#[cfg(test)]
mod tests;
mod transcript;

pub(crate) use pull::gh;
pub(super) use resume::path_var;

use std::path::PathBuf;
use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable};
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::{Connection, OptionalExtension};

/// `dir` is where copies of imported chats are kept.
pub fn register(table: &mut MethodTable, terminals: &Arc<terminals::Terminals>, dir: PathBuf) {
    let imports = imports::Imports::new(terminals.clone(), dir);
    plan::register(table);
    files::register(table);
    pull::register(table);
    chats::register(table, &imports);
    imports::register(table, &imports);
    resume::register(table, &imports);
    browser::register(table);
}

/// The session making the call. These methods are an agent's about itself,
/// so the operator has none.
fn own(ctx: &Ctx<'_>) -> Result<String, RpcError> {
    let row = ctx
        .caller
        .session_row()
        .ok_or_else(|| RpcError::invalid_params("only an agent's session calls this"))?;
    ctx.kernel
        .read(|c| sessions::store::id_of_row(c, row))?
        .ok_or_else(|| RpcError::not_found("this session is gone"))
}

/// Refuse a run's agent: it works unattended in a sandbox, and its person's
/// past chats and signed-in browser are outside it. An agent its person
/// started, and the person, may.
fn attended(ctx: &Ctx<'_>) -> Result<(), RpcError> {
    if ctx.caller.session_row().is_none() {
        return Ok(());
    }
    let id = own(ctx)?;
    match ctx.kernel.read(|c| runner::store::run_of_session(c, &id))? {
        None => Ok(()),
        Some(_) => Err(RpcError::new(
            ErrorKind::Forbidden,
            "a run's agent has no use of its person's browser or past chats",
        )),
    }
}

/// A session's working folder, by id or address.
fn folder(conn: &Connection, session: &str) -> Result<String, RpcError> {
    let id = session.rsplit_once('/').map_or(session, |(_, id)| id);
    conn.query_row("SELECT cwd FROM sessions WHERE id = ?1", [id], |r| {
        r.get::<_, Option<String>>(0)
    })
    .optional()?
    .ok_or_else(|| RpcError::not_found(format!("no session `{session}`")))?
    .ok_or_else(|| RpcError::not_found("the session's folder is not known"))
}

/// A short random hex mark, for ids and fences.
fn mark() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the OS gives random bytes");
    let [a, b, c, d] = bytes;
    format!("{a:02x}{b:02x}{c:02x}{d:02x}")
}
