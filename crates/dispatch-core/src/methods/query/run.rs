//! Running a `home::query::Query` over the boards a caller can read: one
//! project, or every one. Saved views (`view.run`) run through here too.

use home::model::StatusModel;
use home::query::{self, Group, Query, Scope};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;

use crate::homes::status_model;
use crate::methods::caller;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;
use crate::methods::task::types::{TaskView, view};

/// What `task.query` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    /// The matching tasks in order, at most `limit` of them.
    pub tasks: Vec<TaskView>,
    /// How many tasks matched, the limit aside.
    pub total: usize,
    /// The groups, when the query groups; each lists its tasks as indexes
    /// into `tasks`.
    pub groups: Vec<Group>,
    /// The tasks as CSV, when `format` is `csv`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<String>,
}

/// Which boards a query reads.
pub enum Over<'a> {
    One(&'a str),
    Every,
}

/// The projects `over` names that the caller may read.
pub fn readable(ctx: &Ctx<'_>, over: &Over<'_>) -> Result<Vec<Project>, RpcError> {
    match over {
        Over::One(key) => Ok(vec![Board::project_to_read(ctx, key)?]),
        Over::Every => ctx.kernel.read(|conn| {
            Ok(project::all(conn)?
                .into_iter()
                .filter(|p| caller::check_project(ctx, conn, p, caller::Reach::Read).is_ok())
                .collect())
        }),
    }
}

/// Who `me` names in a filter: the calling session, else the operator.
pub fn me(board: &Board, ctx: &Ctx<'_>) -> Result<String, RpcError> {
    Ok(board
        .session(ctx)?
        .map_or_else(|| caller::principal(ctx), |s| s.address))
}

/// Run `q` over the boards `over` names, keeping the first `limit` tasks.
pub fn run(
    board: &Board,
    ctx: &Ctx<'_>,
    over: &Over<'_>,
    q: &Query,
    limit: Option<usize>,
) -> Result<(Answer, Vec<query::Hit>), RpcError> {
    let filter = q.compile().map_err(RpcError::invalid_params)?;
    let me = me(board, ctx)?;
    let now = kernel::now_ms();
    let mut hits = Vec::new();
    let mut statuses: Vec<String> = Vec::new();
    let mut pending = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeMap::new();
    for project in readable(ctx, over)? {
        keys.insert(
            project.id.clone(),
            crate::methods::task::keys::project_key(&project)?,
        );
        let model: StatusModel = status_model(std::path::Path::new(&project.path))?;
        for name in model.names() {
            if !statuses.iter().any(|s| s == name) {
                statuses.push(name.to_owned());
            }
        }
        ctx.kernel.read(|conn| {
            board.read(conn, &project, |state, waiting| {
                let scope = Scope::new(&project.id, state, &model, &me, now);
                for hit in query::matching(&filter, &scope) {
                    if waiting.contains(&hit.id) {
                        pending.insert((project.id.clone(), hit.id.clone()));
                    }
                    hits.push(hit);
                }
                Ok(())
            })
        })?;
    }
    let arranged = query::arrange(q, hits, &statuses, limit);
    let tasks = arranged
        .hits
        .iter()
        .map(|h| {
            let waiting = pending.contains(&(h.project.clone(), h.id.clone()));
            let key = keys.get(&h.project).map_or("", String::as_str);
            view(&h.project, key, &h.id, &h.task, false, waiting)
        })
        .collect();
    let answer = Answer {
        tasks,
        total: arranged.total,
        groups: arranged.groups,
        csv: None,
    };
    Ok((answer, arranged.hits))
}
