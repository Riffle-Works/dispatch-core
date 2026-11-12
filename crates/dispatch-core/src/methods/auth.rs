//! `core.auth`: a connection proves it is the operator.
//!
//! Each core that starts mints a fresh operator token and writes it to
//! `operator.token` in its state directory, which only the operator's OS
//! user can read. The CLI and the app present it when they connect. No
//! program the core starts is given it; sessions get their own tokens.

use std::sync::{Arc, Mutex};

use kernel::methods::{Access, Caller, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::paths::Paths;
use crate::platform;

/// The hash of the running core's operator token.
#[derive(Debug, Default)]
pub struct OperatorToken(Mutex<Option<String>>);

impl OperatorToken {
    /// Mint a token, write it where the operator's clients read it, and
    /// keep its hash.
    pub fn mint(&self, paths: &Paths) -> Result<(), RpcError> {
        let token = format!("dot_{}", kernel::random_hex(32));
        platform::write_private(&paths.operator_token, &token).map_err(|err| {
            RpcError::internal(format!("write {}: {err}", paths.operator_token.display()))
        })?;
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(sessions::tokens::hash(&token));
        Ok(())
    }

    fn matches(&self, token: &str) -> bool {
        let hash = sessions::tokens::hash(token);
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref()
            .is_some_and(|known| known == hash)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AuthParams {
    /// The token in the core's `operator.token` file.
    token: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Authed {
    /// Always `operator`.
    tier: &'static str,
}

pub fn register(table: &mut MethodTable, operator: &Arc<OperatorToken>) {
    let operator = operator.clone();
    table.add(
        method(
            "core.auth",
            "Act as the operator from now on, on this connection.\n\n\
             Present the token in `operator.token` in the core's state directory. A \
             connection starts with no tier at all: it may only prove who it is. The CLI \
             does this for you.",
            move |ctx, p: AuthParams| {
                let slot = ctx.stream.ok_or_else(|| {
                    RpcError::new(ErrorKind::Unavailable, "this transport keeps no identity")
                })?;
                if !operator.matches(&p.token) {
                    return Err(RpcError::new(
                        ErrorKind::Forbidden,
                        "that is not this core's operator token",
                    )
                    .hint("Read it again: each core that starts writes a new one."));
                }
                slot.become_caller(Caller::new(ctx.caller.transport));
                Ok(Authed { tier: "operator" })
            },
        )
        .access(Access::Public),
    );
}
