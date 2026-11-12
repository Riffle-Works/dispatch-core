//! Who calls a task method. A session acts as itself, holds claims under
//! its run's id when it works for a run, and changes only the tasks it holds.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use super::board::Board;
use crate::methods::project::Project;

/// A session calling a task method: who it acts as, and the name it holds
/// claims under (its run's id when it works for a run, else its own id).
#[derive(Debug, Clone)]
pub struct SessionCaller {
    pub address: String,
    pub holder: String,
}

impl Board {
    /// The calling session, or `None` for the operator.
    pub fn session(&self, ctx: &Ctx<'_>) -> Result<Option<SessionCaller>, RpcError> {
        ctx.kernel.read(|conn| {
            let Some(me) = self.sessions.caller(conn, ctx.caller)? else {
                return Ok(None);
            };
            let holder = runner::store::run_of_session(conn, &me.id)?.map_or(me.id, |(run, _)| run);
            Ok(Some(SessionCaller {
                address: me.address,
                holder,
            }))
        })
    }

    /// Refuse a session acting on a task it does not hold the claim on.
    pub fn check_holds(&self, ctx: &Ctx<'_>, project: &Project, id: &str) -> Result<(), RpcError> {
        let Some(me) = self.session(ctx)? else {
            return Ok(());
        };
        let holds = ctx.kernel.read(|conn| {
            self.read(conn, project, |state, _| {
                Ok(state.claims.get(id).is_some_and(|c| c.holder == me.holder))
            })
        })?;
        if holds {
            Ok(())
        } else {
            Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                format!(
                    "`{}` may change only a task it holds; it does not hold {id}",
                    me.holder
                ),
            )
            .hint("Claim it first with `task.claim`."))
        }
    }

    /// Refuse a session naming someone else as a claim's holder.
    pub fn check_holder(&self, ctx: &Ctx<'_>, holder: &str) -> Result<(), RpcError> {
        match self.session(ctx)? {
            Some(me) if me.holder != holder => Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                format!(
                    "a session claims and releases only as itself (`{}`)",
                    me.holder
                ),
            )),
            _ => Ok(()),
        }
    }

    /// Who is acting: the calling session's address, or the operator.
    pub(super) fn actor(&self, ctx: &Ctx<'_>) -> Result<String, RpcError> {
        Ok(self
            .session(ctx)?
            .map_or_else(|| crate::methods::caller::principal(ctx), |me| me.address))
    }
}
