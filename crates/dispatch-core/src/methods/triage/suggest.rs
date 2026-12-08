//! `triage.suggest` and `triage.applySuggestion` (K3): the Overseer's
//! proposal for a task in triage, and applying it. Anyone may read a
//! proposal; the operator may apply one, and the Overseer only under an
//! `edit-task` grant in force for its conversation.

use std::collections::BTreeMap;
use std::path::Path;

use home::model::Fields;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::suggestion::{Suggestion, suggest};
use crate::homes::status_model;
use crate::methods::caller::is_session;
use crate::methods::task::board::{Board, refused};
use crate::methods::task::types::TaskView;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SuggestParams {
    project: String,
    /// The task, in triage.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyParams {
    project: String,
    id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Proposal {
    project: String,
    task: String,
    #[serde(flatten)]
    suggestion: Suggestion,
}

/// Whether an `edit-task` grant is in force for `conversation` (or a
/// standing one). The same test the Overseer's own actions make.
fn granted(conn: &rusqlite::Connection, conversation: &str) -> Result<bool, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM overseer_grants WHERE kind = 'edit-task' AND until_ms > ?1
         AND (conversation IS NULL OR conversation = ?2)",
        (kernel::now_ms(), conversation),
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The proposal for `id`, which must be in triage, and the revs of the
/// fields it would change.
fn proposal(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &crate::methods::project::Project,
    id: &str,
) -> Result<(Suggestion, Fields, BTreeMap<String, u64>), RpcError> {
    let model = status_model(Path::new(&project.path))?;
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            let task = state
                .live(id)
                .ok_or_else(|| refused(home::Refusal::UnknownTask { id: id.to_owned() }))?;
            let status = task
                .value("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if model.kind_of(status) != "triage" {
                return Err(RpcError::invalid_params(format!(
                    "`{id}` is in `{status}`, not in triage"
                )));
            }
            let s = suggest(state, id).unwrap_or_default();
            let mut fields = Fields::new();
            if !s.labels.is_empty() {
                let mut labels: Vec<Value> = task
                    .value("labels")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                labels.extend(s.labels.iter().cloned().map(Value::from));
                fields.insert("labels".into(), Value::from(labels));
            }
            if let Some(a) = &s.assignee {
                fields.insert("assignee".into(), Value::from(a.clone()));
            }
            if let Some(p) = &s.parent {
                fields.insert("parent".into(), Value::from(p.clone()));
            }
            let base = fields
                .keys()
                .map(|k| (k.clone(), task.fields.get(k).map_or(0, |f| f.rev)))
                .collect();
            Ok((s, fields, base))
        })
    })
}

fn apply(board: &Board, ctx: &Ctx<'_>, p: &ApplyParams) -> Result<TaskView, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    board.check_holds(ctx, &project, &p.id)?;
    if is_session(ctx) {
        // The conversation is the one whose turn this session runs, never
        // one the caller names.
        let conversation = crate::methods::overseer::role::mine(ctx)?.id;
        if !ctx.kernel.read(|conn| granted(conn, &conversation))? {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                "a triage suggestion is a proposal until its person accepts it or grants `edit-task`",
            )
            .hint("Ask your person, or propose it with `triage.suggest`."));
        }
    }
    let (_, fields, base) = proposal(board, ctx, &project, &p.id)?;
    if !fields.is_empty() {
        // Through `task.set`, as the caller: its checks (fields, links,
        // holds) are the ones every change to a task passes.
        ctx.kernel.call(
            ctx.caller,
            "task.set",
            json!({ "project": project.id, "id": p.id, "fields": fields, "base": base }),
        )?;
    }
    board.task(ctx, &project, &p.id)
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "triage.suggest",
            "Propose labels, an assignee, a parent and likely duplicates for a task in triage, from the tasks most like it.",
            move |ctx, p: SuggestParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let (suggestion, _, _) = proposal(&b, ctx, &project, &p.id)?;
                Ok(Proposal {
                    project: project.id,
                    task: p.id,
                    suggestion,
                })
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "triage.applySuggestion",
            "Apply the triage proposal's labels, assignee and parent. The Overseer needs an `edit-task` grant.",
            move |ctx, p: ApplyParams| apply(&b, ctx, &p),
        )
        .access(Access::Overseer)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
}
