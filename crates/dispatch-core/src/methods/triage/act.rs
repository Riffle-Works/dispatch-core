//! `task.triage` (K1): accept, decline, mark duplicate or snooze a task in
//! triage, each one command against the status it was read at, so two
//! people triaging the same task do not both win.

use std::collections::BTreeMap;
use std::path::Path;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::decide::{self, Action};
use super::duty;
use crate::homes::status_model;
use crate::methods::task::board::{Board, refused};
use crate::methods::task::types::TaskView;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TriageParams {
    project: String,
    /// The task, in a triage status.
    id: String,
    /// `accept`, `decline`, `duplicate` or `snooze`.
    action: String,
    /// accept: the status to move it to.
    status: Option<String>,
    /// accept: who takes it.
    assignee: Option<String>,
    /// decline: why, kept as a comment.
    reason: Option<String>,
    /// duplicate: the task it repeats.
    of: Option<String>,
    /// snooze: until when, in ms since the epoch.
    until_ms: Option<i64>,
}

fn action(p: &TriageParams) -> Result<Action, RpcError> {
    let need = |what: &str| RpcError::invalid_params(format!("`{}` needs `{what}`", p.action));
    Ok(match p.action.as_str() {
        "accept" => Action::Accept {
            status: p.status.clone(),
            assignee: p.assignee.clone(),
        },
        "decline" => Action::Decline {
            reason: p.reason.clone(),
        },
        "duplicate" => Action::Duplicate {
            of: p.of.clone().ok_or_else(|| need("of"))?,
        },
        "snooze" => Action::Snooze {
            until_ms: p.until_ms.ok_or_else(|| need("untilMs"))?,
        },
        other => {
            return Err(RpcError::invalid_params(format!(
                "`{other}` is not a triage action; use accept, decline, duplicate or snooze"
            )));
        }
    })
}

fn triage(board: &Board, ctx: &Ctx<'_>, p: &TriageParams) -> Result<TaskView, RpcError> {
    let act = action(p)?;
    let project = Board::project(ctx, &p.project)?;
    board.check_holds(ctx, &project, &p.id)?;
    let model = status_model(Path::new(&project.path))?;
    let (status, rev) = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let unknown = |id: &str| refused(home::Refusal::UnknownTask { id: id.to_owned() });
            let task = state.live(&p.id).ok_or_else(|| unknown(&p.id))?;
            if let Action::Duplicate { of } = &act
                && state.live(of).is_none()
            {
                return Err(unknown(of));
            }
            let field = task.fields.get("status");
            Ok((
                field
                    .and_then(|f| f.value.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                field.map_or(0, |f| f.rev),
            ))
        })
    })?;
    let fields = decide::fields(&model, &status, &p.id, &act).map_err(RpcError::invalid_params)?;
    if let Action::Snooze { until_ms } = act {
        duty::snooze(ctx, &project.id, &p.id, Some(until_ms))?;
        return board.task(ctx, &project, &p.id);
    }
    // Through `task.set`, as the caller: its checks (fields, links, a
    // duplicate's target, holds) are the ones every change passes. The
    // base rev makes a second triage of the same task stale.
    ctx.kernel.call(
        ctx.caller,
        "task.set",
        json!({
            "project": project.id,
            "id": p.id,
            "fields": fields,
            "base": BTreeMap::from([("status".to_owned(), rev)]),
        }),
    )?;
    duty::snooze(ctx, &project.id, &p.id, None)?;
    if let Action::Decline {
        reason: Some(reason),
    } = &act
    {
        ctx.kernel.call(
            ctx.caller,
            "task.comment",
            json!({
                "project": project.id,
                "id": p.id,
                "text": format!("Declined in triage: {reason}"),
            }),
        )?;
    }
    board.task(ctx, &project, &p.id)
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "task.triage",
            "Accept, decline, mark duplicate or snooze a task in triage, in one action.",
            move |ctx, p: TriageParams| triage(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["id", "action"])
        .cli_fills(&["project"]),
    );
}
