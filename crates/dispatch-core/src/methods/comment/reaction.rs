//! `reaction.*` (F3): emoji reactions on tasks, comments and updates.

use home::comments::{self, REACTION, Reactions};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::methods::collection;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToggleParams {
    project: String,
    /// `task:<id>`, `comment:<id>` or `update:<id>`.
    target: String,
    /// One emoji, or a short code such as `:+1:`.
    emoji: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListParams {
    project: String,
    target: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct On {
    target: String,
    /// Each emoji to who reacted with it.
    reactions: Reactions,
}

fn toggle(board: &Board, ctx: &Ctx<'_>, p: &ToggleParams) -> Result<On, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let item = collection::write(
        board,
        ctx,
        &project,
        REACTION,
        &p.target,
        json!({ "op": "toggle", "emoji": p.emoji }),
    )?;
    Ok(On {
        target: p.target.clone(),
        reactions: serde_json::from_value(item.value["reactions"].clone()).unwrap_or_default(),
    })
}

fn list(board: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<On, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let reactions = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(comments::reactions(state, &p.target))
        })
    })?;
    Ok(On {
        target: p.target.clone(),
        reactions,
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "reaction.toggle",
            "React to a task, comment or update with an emoji; the same again takes it back.",
            move |ctx, p: ToggleParams| toggle(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["target", "emoji"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "reaction.list",
            "The reactions on a task, comment or update, and who made each.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["target"])
        .cli_fills(&["project"]),
    );
}
