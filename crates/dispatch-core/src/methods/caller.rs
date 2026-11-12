//! Who is calling, as the core decides it, never as params say.
//!
//! [`principal`] is the one place a call's identity is decided. Phase 1
//! trusts the socket's file permissions, so every caller is the operator,
//! a person. Phase 3 replaces the body of `principal` with the session
//! token's tier (a run's MCP presents its own token) and every method that
//! records an actor follows.

use kernel::methods::{Ctx, Transport};
use kernel::rpc::RpcError;

/// The identity the core gives this call.
pub fn principal(ctx: &Ctx<'_>) -> String {
    match ctx.caller.transport {
        // Every binding reaches the operator until sessions carry tokens.
        Transport::Socket | Transport::Stdio | Transport::WebSocket | Transport::InProcess => {
            let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
            format!("human:{user}")
        }
    }
}

/// Who a write is recorded as. A caller may say it acts for a run or an
/// agent (`run:<id>`, `agent:<name>`), which only ever lowers its trust; a
/// claim to be a person arriving as data is refused, since only
/// [`principal`] can say that.
pub fn acting_as(ctx: &Ctx<'_>, named: Option<String>) -> Result<String, RpcError> {
    let Some(named) = named else {
        return Ok(principal(ctx));
    };
    if named.starts_with("run:") || named.starts_with("agent:") {
        if named.len() > 200 || named.chars().any(char::is_control) {
            return Err(RpcError::invalid_params("an author is one short line"));
        }
        return Ok(named);
    }
    Err(RpcError::invalid_params(format!(
        "`{named}` cannot be claimed: an author names a run (`run:<id>`) or an agent \
         (`agent:<name>`); a person is whoever the core says is calling"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel::methods::Caller;

    fn with_ctx<T>(f: impl FnOnce(&Ctx<'_>) -> T) -> T {
        let kernel = crate::methods::api();
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &kernel,
            stream: None,
        };
        f(&ctx)
    }

    #[test]
    fn a_person_cannot_be_claimed_as_data() {
        with_ctx(|ctx| {
            assert!(acting_as(ctx, Some("human:bob".into())).is_err());
            assert!(acting_as(ctx, Some("operator".into())).is_err());
            assert_eq!(acting_as(ctx, Some("run:r-1".into())).unwrap(), "run:r-1");
            assert_eq!(acting_as(ctx, None).unwrap(), principal(ctx));
        });
    }
}
