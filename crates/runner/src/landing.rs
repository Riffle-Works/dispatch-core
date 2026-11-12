//! The merge queue's turn for a run, and closing its task once it landed.

use std::path::Path;

use kernel::rpc::RpcError;
use serde_json::json;

use crate::merge::{self, Rebased};
use crate::model::{Run, RunState, Step};
use crate::pipeline::{Ctx, verify};
use crate::worktree::Worktrees;

/// The merge queue's turn: rebase, verify again, land.
pub(crate) fn land(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let (run, ()) = cx.runner.update(cx.kernel, &run.id, |r| {
        r.state = RunState::Merging;
        Ok(())
    })?;
    cx.show(&run);
    // Someone may land between our rebase and our push; try a few times.
    for _ in 0..3 {
        let onto = match merge::rebase(&run.worktree)? {
            Rebased::Conflict(files) => {
                cx.log(
                    &run.id,
                    "merge",
                    &format!("conflicts with its base in {}", files.join(", ")),
                )?;
                cx.step(&run.id, &Step::Conflict { files })?;
                cx.runner.poke();
                return Ok(());
            }
            Rebased::Clean { onto } => onto,
        };
        if !verify(cx, &run)? {
            cx.step(
                &run.id,
                &Step::Verified {
                    ok: false,
                    failed: Some("verify after rebase".into()),
                },
            )?;
            cx.runner.poke();
            return Ok(());
        }
        match merge::publish(Path::new(&cx.project), &run.worktree) {
            Ok(sha) => {
                cx.log(
                    &run.id,
                    "merge",
                    &format!("landed {sha} on {}", run.worktree.base),
                )?;
                cx.runner.update(cx.kernel, &run.id, |r| {
                    r.landed = Some(sha.clone());
                    r.landed_base = Some(onto.clone());
                    Ok(())
                })?;
                cx.step(&run.id, &Step::Landed)?;
                cx.runner.poke();
                return Ok(());
            }
            Err(err) => cx.log(
                &run.id,
                "merge",
                &format!("the push was refused, retrying: {}", err.message),
            )?,
        }
    }
    Err(RpcError::internal(
        "the base kept moving; three landings were refused",
    ))
}

/// The run landed: close and archive its task, free it, remove its worktree.
pub(crate) fn close(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let landed = cx.config.statuses.roles.landed.clone();
    let _ = cx.op(
        "task.set",
        json!({ "project": run.project, "id": run.task, "status": landed,
                "fields": { "archivedAt": iso_now() } }),
    );
    cx.comment(
        run,
        &format!(
            "Landed by run {} as {}.",
            run.id,
            run.landed.as_deref().unwrap_or("?")
        ),
    );
    cx.release(run);
    Worktrees::remove(Path::new(&cx.project), &run.worktree, false)?;
    cx.log(&run.id, "system", "task closed; worktree removed")
}

/// Now as an ISO 8601 UTC time, for `archivedAt`.
fn iso_now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
