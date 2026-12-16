//! `container.get` and `container.set` (G1, G3): a project's or
//! initiative's own status, lead, members and update schedule, with its
//! health from the latest update.

use home::containers::{self, CONTAINER, Container, Health, Late};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::Board;
use crate::methods::task::refs;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetParams {
    project: String,
    /// The project's or initiative's task id; it may be on another board.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetParams {
    project: String,
    /// The project's or initiative's task id; it may be on another board.
    id: String,
    /// A project: planned, started, paused, completed or canceled. An
    /// initiative: proposed, active, completed or canceled.
    status: Option<String>,
    /// Who leads it (an initiative's owner).
    lead: Option<String>,
    /// Who works on it; replaces the list.
    members: Option<Vec<String>>,
    /// How often its lead posts an update, in days.
    update_every_days: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ContainerView {
    project: String,
    id: String,
    /// `project` or `initiative`.
    kind: String,
    #[serde(flatten)]
    container: Container,
    /// The latest update's.
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<Health>,
    /// Set when an update is overdue.
    #[serde(skip_serializing_if = "Option::is_none")]
    late: Option<Late>,
}

/// The board a container is on and its id there: it may be named from
/// another board.
fn locate(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &str,
    id: &str,
) -> Result<(Project, String), RpcError> {
    let from = Board::project_to_read(ctx, project)?;
    let found = refs::resolve(board, ctx, &from, id)?.ok_or_else(|| {
        RpcError::not_found(format!(
            "no project or initiative `{id}` in `{}`",
            from.name
        ))
    })?;
    Ok((Board::project_to_read(ctx, &found.project)?, found.id))
}

fn get(board: &Board, ctx: &Ctx<'_>, project: &str, id: &str) -> Result<ContainerView, RpcError> {
    let (project, id) = locate(board, ctx, project, id)?;
    let id = id.as_str();
    let now_ms = kernel::now_ms();
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let kind = containers::kind_of(state, id)
                .filter(|k| containers::statuses_for(k).is_some())
                .ok_or_else(|| {
                    RpcError::not_found(format!(
                        "no project or initiative `{id}` in `{}`",
                        project.name
                    ))
                })?;
            Ok(ContainerView {
                project: project.id.clone(),
                id: id.to_owned(),
                kind: kind.to_owned(),
                container: containers::container(state, id),
                health: containers::health(state, id),
                late: containers::late(state, id, now_ms),
            })
        })
    })
}

fn set(board: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<ContainerView, RpcError> {
    let (there, id) = locate(board, ctx, &p.project, &p.id)?;
    let project = Board::project(ctx, &there.id)?;
    let mut c = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(containers::container(state, &id))
        })
    })?;
    c.status = p.status.or(c.status);
    c.lead = p.lead.or(c.lead);
    c.members = p.members.unwrap_or(c.members);
    c.update_every_days = p.update_every_days.or(c.update_every_days);
    collection::write(
        board,
        ctx,
        &project,
        CONTAINER,
        &id,
        json!({ "op": "put", "value": c }),
    )?;
    get(board, ctx, &project.id, &id)
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "container.get",
            "A project's or initiative's status, lead, members, update schedule and health.",
            move |ctx, p: GetParams| get(&b, ctx, &p.project, &p.id),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "container.set",
            "Set a project's or initiative's status, lead, members or update schedule.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
}
