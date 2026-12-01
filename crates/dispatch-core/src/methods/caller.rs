//! Who is calling, as the core decides it, never as params say.
//!
//! [`principal`] is the one place a call's identity is decided, from the
//! tier the connection proved (phase 3): the operator is a person; a
//! session (a run's MCP, or an agent's terminal) is that session, never a
//! person, whatever its params say.

use kernel::methods::{Ctx, Tier};
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::OptionalExtension;

use super::project::Project;

/// The identity the core gives this call.
pub fn principal(ctx: &Ctx<'_>) -> String {
    match ctx.caller.tier {
        // A phone is its person's, deciding from a pocket.
        Tier::Operator | Tier::Phone(_) => {
            let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
            format!("human:{user}")
        }
        Tier::Session(row) => format!("session:{row}"),
        Tier::Anonymous => "anonymous".into(),
    }
}

/// Whether the caller is a session (an agent), not the operator.
pub fn is_session(ctx: &Ctx<'_>) -> bool {
    ctx.caller.session_row().is_some()
}

/// The refusal a session gets for this machine's personal docs and memory,
/// which are its person's alone.
pub fn personal_refused() -> RpcError {
    RpcError::new(
        ErrorKind::Forbidden,
        "a session may not read or write personal docs or memory; they are its person's",
    )
}

/// What a call does in a project: only read it, or change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Read,
    Write,
}

/// Refuse a session reaching a project its working folder is not inside.
/// The operator reaches every project; the Overseer's session reads every
/// project but changes none directly (its changes are actions, which ask
/// first); a run's session reaches its run's. The
/// folder is the one recorded when
/// the operator made the session (`terminal.run`, `session.join`, both
/// operator-only), and nothing lets a session change it: opening either to
/// sessions would let one leave its project.
pub fn check_project(
    ctx: &Ctx<'_>,
    conn: &rusqlite::Connection,
    project: &Project,
    reach: Reach,
) -> Result<(), RpcError> {
    let Some(n) = ctx.caller.session_row() else {
        return Ok(());
    };
    if reach == Reach::Read && super::overseer::role::is_overseer(conn, n) {
        return Ok(());
    }
    // A session working for a run belongs to that run's project; its
    // folder is the run's worktree, which lives outside the project.
    let id: Option<String> = conn
        .query_row("SELECT id FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?;
    if let Some(id) = &id
        && let Some((run, _)) = runner::store::run_of_session(conn, id)?
    {
        return if runner::store::find(conn, &run)?.project == project.id {
            Ok(())
        } else {
            Err(outside(project))
        };
    }
    let cwd: Option<String> = conn
        .query_row("SELECT cwd FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?
        .flatten();
    let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    if cwd.is_some_and(|c| real(&c).starts_with(real(&project.path))) {
        Ok(())
    } else {
        Err(outside(project))
    }
}

fn outside(project: &Project) -> RpcError {
    RpcError::new(
        ErrorKind::Forbidden,
        format!(
            "this session works outside project `{}`; a session reaches only its own project",
            project.name
        ),
    )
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
    use kernel::methods::{Caller, Transport};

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

    #[test]
    fn a_session_is_never_a_person() {
        let kernel = crate::methods::api();
        let ctx = Ctx {
            caller: Caller {
                transport: Transport::Socket,
                tier: Tier::Session(7),
            },
            kernel: &kernel,
            stream: None,
        };
        assert_eq!(principal(&ctx), "session:7");
        assert!(!principal(&ctx).starts_with("human:"));
    }
}
