//! `automation.approve`, and the person's answer to an automation waiting
//! on them in Needs you: approve it as shown, or skip it (it stays
//! unapproved and does not fire).

use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::json;

use super::approval;
use super::types::{ApproveParams, Entry};
use super::{entry, found};
use crate::methods::task::board::Board;

pub fn approve(b: &Board, ctx: &Ctx<'_>, p: &ApproveParams) -> Result<Entry, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let (id, value) = found(b, ctx, &project, &p.automation)?;
    let print = approval::fingerprint(&value);
    if p.fingerprint.as_deref().is_some_and(|f| f != print) {
        return Err(RpcError::conflict(format!(
            "automation `{id}` changed since you were shown it, so nothing was approved"
        ))
        .hint("`automation.get` shows it as it stands, with its fingerprint."));
    }
    let by = crate::methods::caller::principal(ctx);
    ctx.kernel
        .write(|w| approval::approve(w.conn(), &project.id, &id, &print, &by))?;
    entry(ctx, &project, &id, &value)
}

/// The person's answer for the version they were shown: `approve` or
/// `skip`. Answers what came of it.
pub fn answer(
    kernel: &Kernel,
    project: &str,
    automation: &str,
    fingerprint: &str,
    choice: &str,
) -> Result<String, RpcError> {
    match choice {
        "approve" => {
            kernel.call(
                Caller::new(Transport::InProcess),
                "automation.approve",
                json!({ "project": project, "automation": automation,
                        "fingerprint": fingerprint }),
            )?;
            Ok(format!(
                "automation {automation}: approved; it fires here now"
            ))
        }
        "skip" => {
            kernel.write(|w| approval::forget(w.conn(), project, automation))?;
            Ok(format!(
                "automation {automation}: left unapproved; it does not fire here"
            ))
        }
        other => Err(RpcError::invalid_params(format!(
            "`{other}` is not approve or skip"
        ))),
    }
}
