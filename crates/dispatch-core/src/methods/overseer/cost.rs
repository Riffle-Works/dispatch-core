//! What the Overseer spent, and the cap its person sets. The core has one
//! person, so what every conversation spent is that person's.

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
    /// The most the Overseer may spend, in dollars, over every conversation;
    /// left out, no cap.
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
    /// What the Overseer has spent, over every conversation, in dollars.
    spent_usd: f64,
    /// Its cap, when its person set one.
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

/// What every conversation has spent.
pub fn spent_all(conn: &Connection) -> Result<f64, RpcError> {
    Ok(store::list(conn)?
        .iter()
        .map(store::Conversation::cost_usd)
        .sum())
}

/// Why the Overseer may not think now, when `spent` has reached `cap`.
pub fn over_cap(spent: f64, cap: Option<f64>) -> Option<String> {
    let cap = cap?;
    (spent >= cap).then(|| {
        format!(
            "The Overseer has spent ${spent:.2} of its ${cap:.2} cap, so it stops thinking \
             until its person raises the cap (`overseer.cap`)."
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
            spent_usd: conversations.iter().map(|c| c.cost_usd).sum(),
            cap_usd: cap(conn)?,
            conversations,
        })
    })
}

/// Set the cap; conversations it held go back to waiting once under it.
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
        if over_cap(spent_all(w.conn())?, p.usd).is_none() {
            for mut c in store::list(w.conn())? {
                if c.state == TalkState::Capped {
                    c.state = TalkState::Idle;
                    live::save(w, &mut c)?;
                }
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
        .access(Access::Overseer),
    );
    table.add(method(
        "overseer.cap",
        "Cap what the Overseer may spend. At its cap it stops thinking and says so; \
         raising the cap lets it go on.",
        |ctx, p: CapParams| set_cap(ctx, &p),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_holds_once_spending_reaches_it() {
        assert_eq!(over_cap(5.0, None), None);
        assert_eq!(over_cap(0.99, Some(1.0)), None);
        let why = over_cap(1.0, Some(1.0)).unwrap();
        assert!(why.contains("$1.00 of its $1.00 cap"), "{why}");
    }
}
