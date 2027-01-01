//! `run.diff`: a run's changes against its base, for the app's run view
//! and the Overseer. The operator and the Overseer read any run's; a run's
//! own session reads only its own.

use std::path::Path;
use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use runner::diff::RunDiff;
use schemars::JsonSchema;
use serde::Deserialize;

use super::overseer::role;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiffParams {
    /// The run's id.
    run: String,
}

/// Refuse a session other than the Overseer's or the run's own.
fn may_read(ctx: &Ctx<'_>, sessions: &sessions::Sessions, run: &str) -> Result<(), RpcError> {
    let Some(n) = ctx.caller.session_row() else {
        return Ok(());
    };
    if role::check(ctx, n) {
        return Ok(());
    }
    let own = ctx.kernel.read(|conn| {
        let Some(me) = sessions.caller(conn, ctx.caller)? else {
            return Ok(false);
        };
        Ok(runner::store::run_of_session(conn, &me.id)?.is_some_and(|(id, _)| id == run))
    })?;
    if own {
        Ok(())
    } else {
        Err(RpcError::new(
            ErrorKind::Forbidden,
            "a session reads only its own run's diff",
        ))
    }
}

fn diff(ctx: &Ctx<'_>, sessions: &sessions::Sessions, p: &DiffParams) -> Result<RunDiff, RpcError> {
    may_read(ctx, sessions, &p.run)?;
    let (run, project) = ctx.kernel.read(|conn| {
        let run = runner::store::find(conn, &p.run)?;
        let project = super::project::resolve(conn, &run.project)?;
        Ok((run, project))
    })?;
    runner::diff_git::run_diff(&run, Path::new(&project.path))
}

pub fn register(table: &mut MethodTable, sessions: &Arc<sessions::Sessions>) {
    let s = sessions.clone();
    table.add(
        method(
            "run.diff",
            "A run's changes against its base: each file with its status, counts and \
             hunks.\n\nRead from its worktree while it has one, and from its recorded \
             commits once it landed. Binary files are marked without content; past about \
             2 MB or 20,000 lines the hunks stop and `truncated` is set. A run's own \
             session may read its own.",
            move |ctx, p: DiffParams| diff(ctx, &s, &p),
        )
        .reads()
        .positional(&["run"])
        .access(Access::Session),
    );
}
