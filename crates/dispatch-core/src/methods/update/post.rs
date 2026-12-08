//! `update.*` (G2): post an update with health on a project, initiative or
//! milestone; edit or delete your own; list a container's; and list the
//! containers whose update is overdue.

use home::containers::{self, CONTAINER, Health, Late, UPDATE, Update};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::{Board, random_hex};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PostParams {
    project: String,
    /// The project, initiative or milestone.
    container: String,
    health: Health,
    /// Markdown.
    body: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EditParams {
    project: String,
    /// The update.
    id: String,
    health: Option<Health>,
    body: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdParams {
    project: String,
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListParams {
    project: String,
    /// The project, initiative or milestone.
    container: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LateParams {
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateView {
    project: String,
    id: String,
    created_ms: i64,
    #[serde(flatten)]
    update: Update,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Updates {
    /// The latest update's.
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<Health>,
    /// Newest first.
    updates: Vec<UpdateView>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LateOne {
    container: String,
    title: String,
    #[serde(flatten)]
    late: Late,
}

#[derive(Debug, Serialize, JsonSchema)]
struct LateList {
    late: Vec<LateOne>,
}

fn change(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    id: &str,
    op: Value,
) -> Result<Value, RpcError> {
    let item = collection::write(board, ctx, project, UPDATE, id, op)?;
    if item.removed {
        return Ok(json!({ "project": project.id, "id": id, "removed": true }));
    }
    let update: Update = serde_json::from_value(item.value)
        .map_err(|e| RpcError::internal(format!("update `{id}` reads back oddly: {e}")))?;
    serde_json::to_value(UpdateView {
        project: project.id.clone(),
        id: id.to_owned(),
        created_ms: item.created_ms,
        update,
    })
    .map_err(|e| RpcError::internal(e.to_string()))
}

fn list(board: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<Updates, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(Updates {
                health: containers::health(state, &p.container),
                updates: containers::updates(state, &p.container)
                    .into_iter()
                    .map(|(id, created_ms, update)| UpdateView {
                        project: project.id.clone(),
                        id,
                        created_ms,
                        update,
                    })
                    .collect(),
            })
        })
    })
}

fn late(board: &Board, ctx: &Ctx<'_>, p: &LateParams) -> Result<LateList, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let now_ms = kernel::now_ms();
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let late = state
                .collections
                .get(CONTAINER)
                .into_iter()
                .flatten()
                .filter_map(|(id, _)| {
                    let late = containers::late(state, id, now_ms)?;
                    let title = state.live(id)?.value("title")?.as_str()?.to_owned();
                    Some(LateOne {
                        container: id.clone(),
                        title,
                        late,
                    })
                })
                .collect();
            Ok(LateList { late })
        })
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "update.post",
            "Post an update with health (on track, at risk, off track) on a project, initiative or milestone.",
            move |ctx, p: PostParams| {
                let project = Board::project(ctx, &p.project)?;
                let id = format!("u-{}", random_hex());
                change(
                    &b,
                    ctx,
                    &project,
                    &id,
                    json!({ "op": "post", "container": p.container, "health": p.health, "body": p.body }),
                )
            },
        )
        .access(Access::Session)
        .positional(&["container", "health", "body"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "update.edit",
            "Change your update's health or text.",
            move |ctx, p: EditParams| {
                let project = Board::project(ctx, &p.project)?;
                change(
                    &b,
                    ctx,
                    &project,
                    &p.id,
                    json!({ "op": "edit", "health": p.health, "body": p.body }),
                )
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "update.delete",
            "Delete your update.",
            move |ctx, p: IdParams| {
                let project = Board::project(ctx, &p.project)?;
                change(&b, ctx, &project, &p.id, json!({ "op": "delete" }))
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "update.list",
            "A container's updates, newest first, and its health.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["container"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "update.late",
            "Projects and initiatives whose scheduled update is overdue, with who should post it.",
            move |ctx, p: LateParams| late(&b, ctx, &p),
        )
        .access(Access::Session)
        .cli_fills(&["project"]),
    );
}
