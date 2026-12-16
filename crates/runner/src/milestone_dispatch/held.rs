//! A task its person approved through the Overseer that changed before it
//! started: held with the version they are shown, until they approve that
//! version or skip it. One that changes again is shown afresh.

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::json;

use super::act::{advance, deciding};
use super::store::{put, put_held, seen, set_launch, stored};
use super::{Approval, Kid, Seen, approval};
use crate::runtime::Runner;
use crate::start::text;

/// Why a task approved through the Overseer waits on its person again.
pub const CHANGED: &str = "changed since you approved; it waits for you to approve it again";

/// Hold a task that changed since its person approved it: it waits on them
/// in Needs you (`milestone.approveTask`), showing this version.
pub(super) fn hold(
    runner: &Runner,
    kernel: &Kernel,
    (project, m): (&str, &str),
    k: &Kid,
) -> Result<(), RpcError> {
    put_held(kernel, project, m, &k.id, &Seen::of(k))?;
    let said = format!("{} {CHANGED}.", k.key);
    let _ = runner.op(
        kernel,
        "task.comment",
        json!({ "project": project, "id": m, "text": said }),
    );
    Ok(())
}

/// A held task that changed again since it was shown is shown afresh.
pub(super) fn recheck(
    kernel: &Kernel,
    (project, m): (&str, &str),
    k: &Kid,
) -> Result<(), RpcError> {
    match kernel.read(|c| seen(c, project, m, &k.id))? {
        Some(s) if s.updated != k.updated => put_held(kernel, project, m, &k.id, &Seen::of(k)),
        _ => Ok(()),
    }
}

/// The person's answer for a held task: `approve` queues the version they
/// were shown (`updated` names it), `skip` leaves it out. Answers the runs
/// started by approving.
pub fn approve_task(
    runner: &Runner,
    kernel: &Kernel,
    (project, m): (&str, &str),
    task: &str,
    choice: &str,
    updated: Option<&str>,
) -> Result<Vec<String>, RpcError> {
    {
        let _one = deciding();
        let shown = kernel.read(|c| seen(c, project, m, task))?;
        let Some((mut launch, state, _)) = kernel.read(|c| stored(c, project, m))? else {
            return Err(RpcError::not_found(format!(
                "milestone {m} was not dispatched"
            )));
        };
        let Some(shown) = shown.filter(|_| state == "running") else {
            return Err(RpcError::not_found(format!(
                "{task} does not wait on you in milestone {m}'s dispatch"
            )));
        };
        match choice {
            "approve" => {
                let now = crate::start::task(runner, kernel, project, task)?;
                let stamp = text(&now, "updated");
                match approval(&shown, updated, stamp) {
                    Approval::Queue(stamp) => {
                        launch
                            .approved
                            .get_or_insert_with(Default::default)
                            .insert(task.to_owned(), stamp);
                        set_launch(kernel, project, m, &launch)?;
                        put(kernel, project, m, task, "queued", None)?;
                    }
                    Approval::NotShown => {
                        return Err(RpcError::conflict(
                            "that is not the version waiting on you; look again",
                        ));
                    }
                    Approval::ChangedAgain => {
                        let again = Seen {
                            updated: stamp.to_owned(),
                            title: text(&now, "title").to_owned(),
                            body: text(&now, "body").to_owned(),
                        };
                        put_held(kernel, project, m, task, &again)?;
                        return Err(RpcError::conflict(
                            "it changed again; it waits on you as it is now",
                        ));
                    }
                }
            }
            "skip" => put(kernel, project, m, task, "skipped", None)?,
            other => {
                return Err(RpcError::invalid_params(format!(
                    "`{other}` is not a choice: `approve` or `skip`"
                )));
            }
        }
    }
    advance(runner, kernel, project, m)
}
