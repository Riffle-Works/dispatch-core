//! Which session is the Overseer's: the terminal running the current turn
//! of a conversation. Only it (and the operator) may call the methods that
//! need `Access::Overseer`, and it alone among sessions reaches every
//! project; a run's session never does.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};

use super::store::{self, Conversation};

/// A session's id from its row number.
pub fn session_id(conn: &Connection, n: i64) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row("SELECT id FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?)
}

/// The conversation whose running turn is the session with row `n`.
pub fn conversation_of_row(conn: &Connection, n: i64) -> Result<Option<Conversation>, RpcError> {
    let Some(id) = session_id(conn, n)? else {
        return Ok(None);
    };
    let Some(conversation) = store::conversation_of(conn, &id)? else {
        return Ok(None);
    };
    Ok(store::get(conn, &conversation)?.filter(|c| c.session.as_deref() == Some(id.as_str())))
}

/// Whether the session with row `n` holds the Overseer's role now.
pub fn is_overseer(conn: &Connection, n: i64) -> bool {
    conversation_of_row(conn, n).is_ok_and(|c| c.is_some())
}

/// The kernel's role check for `Access::Overseer`.
pub fn check(ctx: &Ctx<'_>, n: i64) -> bool {
    ctx.kernel
        .read(|conn| Ok(is_overseer(conn, n)))
        .unwrap_or(false)
}

/// The conversation the calling session runs a turn of; refused for the
/// operator and every other session.
pub fn mine(ctx: &Ctx<'_>) -> Result<Conversation, RpcError> {
    let refused = || {
        RpcError::invalid_params(
            "only the Overseer's own session calls this; the operator uses \
             `overseer.conversation`",
        )
    };
    let n = ctx.caller.session_row().ok_or_else(refused)?;
    ctx.kernel
        .read(|conn| conversation_of_row(conn, n))?
        .ok_or_else(refused)
}
