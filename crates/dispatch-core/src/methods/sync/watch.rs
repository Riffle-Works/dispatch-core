//! Watching a Linear issue: after each pass that saw it change (a field
//! pulled, or a new comment), every session or person watching it gets a
//! notice in their inbox.

use std::collections::BTreeSet;

use integrate::engine::Summary;
use integrate::tracker::Provider;
use integrate::workspace::Workspace;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::json;

use super::store::{self, Watch};
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// The watches a pass's changed issues set off, in order.
pub fn notices<'w>(watches: &'w [Watch], changed: &[String]) -> Vec<&'w Watch> {
    let changed: BTreeSet<&str> = changed.iter().map(String::as_str).collect();
    watches
        .iter()
        .filter(|w| changed.contains(w.issue.as_str()))
        .collect()
}

/// Tell each watcher of an issue the pass saw change. Best effort: a
/// notice that cannot be sent is logged, never fails the pass.
pub fn notify(ctx: &Ctx<'_>, project: &Project, provider: Provider, summary: &Summary) {
    if provider != Provider::Linear || summary.changed.is_empty() {
        return;
    }
    let Ok(watches) = ctx.kernel.read(|conn| store::watches(conn, &project.id)) else {
        return;
    };
    for w in notices(&watches, &summary.changed) {
        let body = format!(
            "Linear issue {} changed in project {}. Read it with `linear_issue`.",
            w.key, project.name
        );
        let sent = ctx.kernel.call(
            Caller::new(Transport::InProcess),
            "message.send",
            json!({ "to": [w.address], "body": body, "kind": "notice" }),
        );
        if let Err(e) = sent {
            crate::server::log(&format!(
                "linear watch {} → {}: {}",
                w.key, w.address, e.message
            ));
        }
    }
}

/// Who a watch is for: the calling session's address, or the operator's.
pub(super) fn address(board: &Board, ctx: &Ctx<'_>) -> Result<String, RpcError> {
    if ctx.caller.session_row().is_none() {
        return Ok(format!("human:{}", board.sessions.reader.operator));
    }
    let me = ctx.kernel.call(ctx.caller, "session.whoami", json!({}))?;
    me["address"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| RpcError::internal("this session has no address"))
}

/// Start or stop watching an issue, by key. A watch is a session's: its
/// notices come from the core as the operator, so the operator's own would
/// never reach them (a sender is not sent their own mail).
pub fn watch_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linear: &dyn Workspace,
    key: &str,
    stop: bool,
) -> Result<bool, RpcError> {
    if ctx.caller.session_row().is_none() {
        return Err(RpcError::invalid_params(
            "a watch is a session's: its notices go to that session's inbox",
        )
        .hint("Agents call `linear_watch`; on the board, a synced task shows the change."));
    }
    let issue = linear
        .by_key(key)
        .map_err(|e| super::tools::failed(&e))?
        .ok_or_else(|| RpcError::not_found(format!("Linear has no issue `{key}` in this team")))?;
    let w = Watch {
        issue: issue.id,
        key: issue.key,
        address: address(board, ctx)?,
    };
    ctx.kernel
        .write(|wr| store::watch(wr.conn(), &project.id, &w, stop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_watchers_of_a_changed_issue_hear_of_it() {
        let w = |issue: &str, address: &str| Watch {
            issue: issue.into(),
            key: format!("ENG-{issue}"),
            address: address.into(),
        };
        let all = vec![w("1", "a"), w("1", "b"), w("2", "a")];
        let heard: Vec<(&str, &str)> = notices(&all, &["1".into(), "3".into()])
            .iter()
            .map(|w| (w.issue.as_str(), w.address.as_str()))
            .collect();
        assert_eq!(heard, vec![("1", "a"), ("1", "b")]);
        assert_eq!(notices(&all, &[]), Vec::<&Watch>::new());
    }
}
