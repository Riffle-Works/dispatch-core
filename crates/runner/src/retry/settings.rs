//! `usage.settings` and `usage.configure`: what the core does when an
//! agent runs out of usage. Kept in the core's database, one row, so every
//! surface sees the same.

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every `usage.*` setting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Try a run or an Overseer conversation whose agent ran out of usage
    /// again by itself, once, when the agent said its usage resets. Off
    /// unless its person turns it on.
    #[serde(default)]
    pub retry_at_reset: bool,
}

/// A change to the settings: each one given replaces the stored one.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub retry_at_reset: Option<bool>,
}

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "runner/0010-usage-settings",
    sql: "CREATE TABLE usage_settings (only INTEGER PRIMARY KEY CHECK (only = 1), json TEXT NOT NULL);",
}];

/// The stored settings, or the defaults.
pub fn read(conn: &rusqlite::Connection) -> Result<Settings, RpcError> {
    let row: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT json FROM usage_settings WHERE only = 1",
        [],
        |r| r.get(0),
    ))?;
    Ok(row
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default())
}

fn write(conn: &rusqlite::Connection, s: &Settings) -> Result<(), RpcError> {
    let json = serde_json::to_string(s).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT OR REPLACE INTO usage_settings (only, json) VALUES (1, ?1)",
        [json],
    )?;
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

pub(crate) fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    table.add(
        method(
            "usage.settings",
            "What the core does when an agent runs out of usage: `retryAtReset`.",
            |ctx, _: Nothing| ctx.kernel.read(read),
        )
        .access(Access::Overseer),
    );
    table.add(method(
        "usage.configure",
        "Change what the core does when an agent runs out of usage; each setting given \
         replaces the stored one. `retryAtReset` tries a run or an Overseer conversation \
         again by itself, once, when its agent said its usage resets.",
        |ctx, change: Change| -> Result<Settings, RpcError> {
            ctx.kernel.write(|w| {
                let mut next = read(w.conn())?;
                if let Some(on) = change.retry_at_reset {
                    next.retry_at_reset = on;
                }
                write(w.conn(), &next)?;
                Ok(next)
            })
        },
    ));
}
