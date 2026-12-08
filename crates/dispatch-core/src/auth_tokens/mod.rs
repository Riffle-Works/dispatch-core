//! Personal API tokens (O3): a person's scripts and other tools call the
//! core with a token of their own, scoped to `read` or `write`, instead of
//! the operator token.
//!
//! The operator mints one with `token.create` (it is shown once; the core
//! keeps only its hash), lists them and revokes them. A connection presents
//! one with `token.auth` and from then on calls as the operator, held to
//! the token's scope on every call (`scope::allows`, an explicit list of
//! board methods), and refused from the first call after the token is
//! revoked or expires. A token cannot subscribe to events, so no stream
//! outlives a revocation.

mod scope;
mod store;

use kernel::methods::{Access, Caller, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::task::board::Board;
pub use scope::Scope;
use store::TokenInfo;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// The longest a name is kept.
const MAX_NAME: usize = 100;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CreateParams {
    /// What it is for, to tell it apart in `token.list`.
    name: String,
    /// `read` (only methods that read) or `write`.
    scope: Scope,
    /// Days until it stops working; it lasts until revoked when left out.
    expires_days: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Created {
    /// The token. Shown this once: the core keeps only its hash.
    token: String,
    #[serde(flatten)]
    info: TokenInfo,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
struct TokenList {
    tokens: Vec<TokenInfo>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RevokeParams {
    id: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Revoked {
    revoked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AuthParams {
    /// A personal API token from `token.create`.
    token: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Authed {
    /// Always `token`.
    tier: &'static str,
    scope: Scope,
}

fn forbidden(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Forbidden, message)
}

/// Add the token methods, and hold token callers to their scopes.
pub fn register(table: &mut MethodTable, _board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    hold_to_scope(table);
    add_create(table);
    add_manage(table);
    add_auth(table);
}

fn hold_to_scope(table: &mut MethodTable) {
    table.set_token_check(Box::new(|ctx, id, def| {
        let now = kernel::now_ms();
        let info = ctx.kernel.read(|conn| store::one(conn, id))?;
        match info {
            Some(t) if t.live(now) => {
                scope::allows(t.scope, def.name, !def.paths.is_empty()).map_err(forbidden)
            }
            _ => Err(forbidden("this token was revoked or has expired")
                .hint("Make a new one with `dispatch-core token create`.")),
        }
    }));
}

fn add_create(table: &mut MethodTable) {
    table.add(
        method(
            "token.create",
            "Make a personal API token for a script or another tool.\n\nA `read` token reads \
         tasks, docs and projects; a `write` token also changes tasks and docs. Neither \
         reaches past the board. The token is shown once.",
            |ctx, p: CreateParams| {
                let name = p.name.trim();
                if name.is_empty() || name.chars().count() > MAX_NAME {
                    return Err(RpcError::invalid_params(format!(
                        "a token's name is 1 to {MAX_NAME} characters"
                    )));
                }
                let token = format!("dpt_{}", kernel::random_hex(32));
                let now = kernel::now_ms();
                let expires = p.expires_days.map(|d| now + i64::from(d) * DAY_MS);
                let hash = sessions::tokens::hash(&token);
                let info = ctx
                    .kernel
                    .write(|w| store::insert(w.conn(), name, &hash, p.scope, now, expires))?;
                Ok(Created { token, info })
            },
        )
        .positional(&["name", "scope"])
        .render(|v| {
            format!(
                "{}\n\nKeep it now: it is not shown again.",
                v["token"].as_str().unwrap_or("")
            )
        }),
    );
}

fn add_manage(table: &mut MethodTable) {
    table.add(
        method(
            "token.list",
            "List personal API tokens: never their secrets.",
            |ctx, _: NoParams| {
                Ok(TokenList {
                    tokens: ctx.kernel.read(store::list)?,
                })
            },
        )
        .render(|v| {
            let tokens = v["tokens"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if tokens.is_empty() {
                return "No tokens.".into();
            }
            tokens
                .iter()
                .map(|t| {
                    let gone = if t["revokedMs"].is_null() {
                        ""
                    } else {
                        "  revoked"
                    };
                    format!(
                        "{}  {}  {}{gone}",
                        t["id"],
                        t["scope"].as_str().unwrap_or(""),
                        t["name"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }),
    );
    table.add(
        method(
            "token.revoke",
            "Revoke a personal API token. Connections using it are refused from their next call.",
            |ctx, p: RevokeParams| {
                let revoked = ctx
                    .kernel
                    .write(|w| store::revoke(w.conn(), p.id, kernel::now_ms()))?;
                Ok(Revoked { revoked })
            },
        )
        .positional(&["id"]),
    );
}

fn add_auth(table: &mut MethodTable) {
    table.add(
        method(
            "token.auth",
            "Act with a personal API token from now on, on this connection.",
            |ctx, p: AuthParams| {
                let slot = ctx.stream.ok_or_else(|| {
                    RpcError::new(ErrorKind::Unavailable, "this transport keeps no identity")
                })?;
                let now = kernel::now_ms();
                let hash = sessions::tokens::hash(&p.token);
                let info = ctx.kernel.read(|conn| store::by_hash(conn, &hash))?;
                let Some(info) = info.filter(|t| t.live(now)) else {
                    return Err(forbidden("that is not a live personal API token"));
                };
                ctx.kernel.write(|w| store::used(w.conn(), info.id, now))?;
                slot.become_caller(Caller::token(ctx.caller.transport, info.id));
                Ok(Authed {
                    tier: "token",
                    scope: info.scope,
                })
            },
        )
        .access(Access::Public),
    );
}

#[cfg(test)]
mod tests;
