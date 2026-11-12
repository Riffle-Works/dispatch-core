//! Grants (a person allowing a kind of action for a while) and whether
//! this core's Overseer is willing to lead.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use super::{ACTIONS, GrantParams, Grants, Willing, WillingParams};

/// Whether this core's Overseer is on and willing to lead; it is until
/// its person says otherwise.
pub(super) fn willing(conn: &rusqlite::Connection) -> Result<bool, RpcError> {
    let row: Option<bool> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT willing FROM overseer_willing WHERE only = 1",
        [],
        |r| r.get(0),
    ))?;
    Ok(row.unwrap_or(true))
}

pub(super) fn set_willing(ctx: &Ctx<'_>, p: &WillingParams) -> Result<Willing, RpcError> {
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_willing (only, willing) VALUES (1, ?1)",
            [p.willing],
        )?;
        Ok(())
    })?;
    Ok(Willing { willing: p.willing })
}

pub(super) fn grant(ctx: &Ctx<'_>, p: &GrantParams) -> Result<Grants, RpcError> {
    if !ACTIONS.contains(&p.kind.as_str()) {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not an action; use one of: {}",
            p.kind,
            ACTIONS.join(", ")
        )));
    }
    let until = kernel::now_ms() + i64::from(p.minutes) * 60_000;
    let by = crate::methods::caller::principal(ctx);
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_grants (kind, until_ms, by, conversation)
             VALUES (?1, ?2, ?3, ?4)",
            (&p.kind, until, by, &p.conversation),
        )?;
        Ok(())
    })?;
    grants(ctx)
}

pub(super) fn grants(ctx: &Ctx<'_>) -> Result<Grants, RpcError> {
    let now = kernel::now_ms();
    ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT kind, until_ms FROM overseer_grants WHERE until_ms > ?1")?;
        let rows = stmt.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(Grants {
            grants: rows.collect::<Result<_, _>>()?,
        })
    })
}

/// Whether a grant for `kind` is in force now: an action of that kind is
/// taken without asking.
pub(super) fn granted(conn: &rusqlite::Connection, kind: &str) -> Result<bool, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM overseer_grants WHERE kind = ?1 AND until_ms > ?2",
        (kind, kernel::now_ms()),
        |r| r.get(0),
    )?;
    Ok(n > 0)
}
