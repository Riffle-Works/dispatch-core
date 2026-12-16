//! `initiative.tree` (G3): initiatives nested up to five levels, with the
//! projects under each and progress rolled up from every task below.

use std::path::Path;

use home::model::StatusModel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use planning::initiatives::{Node, roots, tree};
use planning::{Plan, Settings, dates};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::homes::project_config;
use crate::methods::project::Project;
use crate::methods::task::board::Board;
use crate::methods::task::refs;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TreeParams {
    project: String,
    /// One initiative; every top-level one when absent.
    id: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Trees {
    initiatives: Vec<Node>,
}

/// A board's plan as of now, by its own statuses and settings.
fn plan_of(board: &Board, ctx: &Ctx<'_>, project: &Project, now_ms: i64) -> Result<Plan, RpcError> {
    let config = project_config(Path::new(&project.path))?;
    let model = StatusModel::from_config(&config)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", project.path)))?;
    let settings = Settings::from_config(&config)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", project.path)))?;
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            Ok(Plan::new(
                state,
                &model,
                settings,
                dates::today(now_ms),
                now_ms,
            ))
        })
    })
}

fn trees(board: &Board, ctx: &Ctx<'_>, p: &TreeParams) -> Result<Trees, RpcError> {
    let mut project = Board::project_to_read(ctx, &p.project)?;
    // One initiative may be named from another board.
    let id = match &p.id {
        Some(text) => {
            let found = refs::resolve(board, ctx, &project, text)?.ok_or_else(|| {
                RpcError::not_found(format!("no initiative `{text}` in `{}`", project.name))
            })?;
            project = Board::project_to_read(ctx, &found.project)?;
            Some(found.id)
        }
        None => None,
    };
    let now_ms = kernel::now_ms();
    let mut plan = plan_of(board, ctx, &project, now_ms)?;
    // Board projects and tasks on other boards, under initiatives here.
    for other in refs::boards(ctx, &project)?.iter().skip(1) {
        plan.adopt_under(&plan_of(board, ctx, other, now_ms)?);
    }
    let initiatives = match &id {
        Some(id) => vec![tree(&plan, id).ok_or_else(|| {
            RpcError::not_found(format!("no initiative `{id}` in `{}`", project.name))
        })?],
        None => roots(&plan)
            .iter()
            .filter_map(|i| tree(&plan, &i.id))
            .collect(),
    };
    Ok(Trees { initiatives })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "initiative.tree",
            "Initiatives nested up to five levels, each with its projects and the progress of every task under it.",
            move |ctx, p: TreeParams| trees(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
}
