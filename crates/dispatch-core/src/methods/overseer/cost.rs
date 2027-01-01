//! What the Overseer spent, and the cap its person sets. The core has one
//! person, so what every conversation spent is that person's. The cap only
//! warns: past it, the Overseer says so once and keeps thinking.

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live;
use super::store::{self, TalkState};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0004-cap",
    sql: "CREATE TABLE overseer_cap (only INTEGER PRIMARY KEY CHECK (only = 1), cap_usd REAL);",
}];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CapParams {
    /// Warn once the Overseer has spent this many dollars, over every
    /// conversation; left out, no warning. It never stops the Overseer.
    usd: Option<f64>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Spent {
    id: String,
    cost_usd: f64,
    turns: u32,
    context_tokens: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Cost {
    /// What the Overseer has spent, over every conversation and grade, in
    /// dollars.
    spent_usd: f64,
    /// Of that, what grading teammates' asks cost (`connection.policy`).
    grading_usd: f64,
    /// Its cap, when its person set one: a warning, never a stop.
    cap_usd: Option<f64>,
    conversations: Vec<Spent>,
}

/// The cap in force.
pub fn cap(conn: &Connection) -> Result<Option<f64>, RpcError> {
    Ok(conn
        .query_row("SELECT cap_usd FROM overseer_cap WHERE only = 1", [], |r| {
            r.get(0)
        })
        .optional()?
        .flatten())
}

/// What the Overseer has spent: every conversation, and the teammates'
/// asks it graded.
pub fn spent_all(conn: &Connection) -> Result<f64, RpcError> {
    let talks: f64 = store::list(conn)?
        .iter()
        .map(store::Conversation::cost_usd)
        .sum();
    Ok(talks + crate::team::connection::store::spent(conn)?)
}

/// The notice for `spent` past `cap`, under a key naming the cap so each
/// cap warns once per conversation. Nothing stops for it.
pub fn past_cap(spent: f64, cap: Option<f64>) -> Option<(String, String)> {
    let cap = cap?;
    (spent >= cap).then(|| {
        (
            format!("cap-{cap}"),
            format!(
                "The Overseer has spent {}, past its {} spend warning. It keeps going; \
                 `overseer.cap` sets another.",
                runner::model::usd(spent),
                runner::model::usd(cap)
            ),
        )
    })
}

fn cost(ctx: &Ctx<'_>) -> Result<Cost, RpcError> {
    ctx.kernel.read(|conn| {
        let conversations: Vec<Spent> = store::list(conn)?
            .into_iter()
            .map(|c| Spent {
                cost_usd: c.cost_usd(),
                turns: c.turns,
                context_tokens: c.context_tokens,
                id: c.id,
            })
            .collect();
        Ok(Cost {
            spent_usd: spent_all(conn)?,
            grading_usd: crate::team::connection::store::spent(conn)?,
            cap_usd: cap(conn)?,
            conversations,
        })
    })
}

/// Set the cap. A conversation an older build held at its cap goes back to
/// waiting: the cap only warns now.
fn set_cap(ctx: &Ctx<'_>, p: &CapParams) -> Result<Cost, RpcError> {
    if p.usd.is_some_and(|u| !u.is_finite() || u < 0.0) {
        return Err(RpcError::invalid_params(
            "a cap is a dollar amount, 0 or more",
        ));
    }
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_cap (only, cap_usd) VALUES (1, ?1)",
            [p.usd],
        )?;
        for mut c in store::list(w.conn())? {
            if c.state == TalkState::Capped {
                c.state = TalkState::Idle;
                live::save(w, &mut c)?;
            }
        }
        Ok(())
    })?;
    cost(ctx)
}

pub fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    table.add(
        method(
            "overseer.cost",
            "What the Overseer has spent, per conversation and in all, and its cap.",
            |ctx, _: NoParams| cost(ctx),
        )
        .reads()
        .access(Access::Overseer),
    );
    table.add(method(
        "overseer.cap",
        "Warn once the Overseer has spent this much. Past it, it says so once in the \
         conversation and keeps thinking; nothing stops it.",
        |ctx, p: CapParams| set_cap(ctx, &p),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_warns_once_spending_reaches_it() {
        assert_eq!(past_cap(5.0, None), None);
        assert_eq!(past_cap(0.99, Some(1.0)), None);
        let (key, why) = past_cap(1.0, Some(1.0)).unwrap();
        assert!(why.contains("$1.00, past its $1.00 spend warning"), "{why}");
        assert_ne!(
            key,
            past_cap(3.0, Some(2.0)).unwrap().0,
            "a new cap warns anew"
        );
    }
}
