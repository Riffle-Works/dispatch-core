//! Running sync passes: one now (`integrate.sync`), or every due one on a
//! timer while the core runs. Only the core the project's line names as
//! its syncer runs passes for it.

use std::sync::Arc;

use home::model::StatusModel;
use integrate::engine::{Local, Pass, Summary, iso};
use integrate::github::Github;
use integrate::http::{Http, Network};
use integrate::linear::Linear;
use integrate::pr;
use integrate::tracker::{Provider, Tracker};
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::Value;

use super::local::BoardLocal;
use super::role::core_id;
use super::store::{self, Linked};
use crate::homes::{Homes, status_model};
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

/// Refuse unless this core is the project's syncer.
pub fn check_role(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<(), RpcError> {
    let me = ctx.kernel.write(|w| core_id(w.conn()))?;
    let syncer = board.read(project, |log| Ok(log.state().syncer.clone()))?;
    match syncer {
        Some(s) if s.core == me => Ok(()),
        Some(s) => Err(RpcError::conflict(format!(
            "core `{}` syncs this project, not this one",
            s.core
        ))
        .hint("Run `dispatch-core sync take --from <core>` to take over.")),
        None => Err(RpcError::conflict("no core syncs this project yet")
            .hint("Run `dispatch-core sync take`.")),
    }
}

/// Make review tasks for open pull requests and retire those whose pull
/// request ended.
pub(super) fn review_pulls<H: Http>(
    github: &Github<H>,
    local: &mut BoardLocal<'_>,
    model: &StatusModel,
    now: i64,
    s: &mut Summary,
) {
    let open = match github.pulls("open") {
        Ok(p) => p,
        Err(e) => return s.errors.push(format!("pull requests: {e}")),
    };
    let tasks: Vec<(String, String, bool)> = match local.tasks() {
        Ok(t) => t
            .into_iter()
            .filter_map(|t| {
                let from = t.fields.get("derivedFrom")?.as_str()?.to_owned();
                let status = t.fields.get("status").and_then(Value::as_str).unwrap_or("");
                Some((t.id, from, model.is_done(status)))
            })
            .collect(),
        Err(e) => return s.errors.push(e),
    };
    let (create, retire) = pr::plan(&open, &tasks);
    for n in create {
        if let Some(p) = open.iter().find(|p| p.number == n)
            && let Err(e) = local.create(pr::review_task(p))
        {
            s.errors.push(format!("review task for #{n}: {e}"));
        }
    }
    for id in retire {
        // Missing from the open list is not enough: retire only when the
        // pull request itself says it is closed (or merged).
        let number = tasks
            .iter()
            .find(|(t, _, _)| *t == id)
            .and_then(|(_, from, _)| pr::number_of(from));
        let closed = number.map(|n| github.pull(n));
        match closed {
            Some(Ok(p)) if p.state == "closed" => {}
            Some(Err(e)) => {
                s.errors.push(format!("pull request of {id}: {e}"));
                continue;
            }
            Some(Ok(_)) | None => continue,
        }
        let mut fields = integrate::merge::Values::new();
        fields.insert("status".into(), Value::from(model.roles.landed.as_str()));
        fields.insert("archivedAt".into(), Value::from(iso(now)));
        if let Err(e) = local.set(&id, fields) {
            s.errors.push(format!("retire {id}: {e}"));
        }
    }
}

/// Run one pass over a connection against the given tracker, and keep its
/// bookkeeping. The caller has checked the sync role.
pub fn pass_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    tracker: &dyn Tracker,
    import: bool,
) -> Result<Summary, RpcError> {
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
    };
    let now = kernel::now_ms();
    let summary = Pass {
        local: &mut local,
        tracker,
        model: &model,
        mapping: &linked.settings.mapping,
        state: &mut linked.state,
        now_ms: now,
    }
    .run(import);
    ctx.kernel
        .write(|w| store::finish(w.conn(), linked, &summary, now))?;
    Ok(summary)
}

/// Run one pass now, over the network.
pub fn pass(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    import: bool,
) -> Result<Summary, RpcError> {
    let missing = |what: &str| RpcError::invalid_params(format!("this connection has no {what}"));
    match linked.provider {
        Provider::Linear => {
            let team = linked
                .settings
                .team
                .clone()
                .ok_or_else(|| missing("team"))?;
            let client = Linear::new(Network::default(), &linked.token, &team);
            pass_with(board, ctx, project, linked, &client, import)
        }
        Provider::Github => {
            let repo = linked
                .settings
                .repo
                .clone()
                .ok_or_else(|| missing("repository"))?;
            let client = Github::new(Network::default(), &linked.token, &repo);
            let mut summary = pass_with(board, ctx, project, linked, &client, import)?;
            if linked.settings.review_pulls {
                let model = status_model(std::path::Path::new(&project.path))?;
                let mut local = BoardLocal {
                    board,
                    ctx,
                    project,
                    model: &model,
                };
                review_pulls(&client, &mut local, &model, kernel::now_ms(), &mut summary);
            }
            Ok(summary)
        }
    }
}

/// Every due pass this core should run: called on a timer by the server.
pub fn run_due(kernel: &Kernel, homes: Arc<Homes>) {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    let board = Board { homes };
    let now = kernel::now_ms();
    let Ok(links) = kernel.read(|conn| store::list(conn, None)) else {
        return;
    };
    for mut linked in links
        .into_iter()
        .filter(|l| store::due(l.last_ms, l.settings.interval_sec, now))
    {
        let Ok(project) = kernel.read(|conn| project::resolve(conn, &linked.project)) else {
            continue;
        };
        if check_role(&board, &ctx, &project).is_err() {
            continue;
        }
        if let Err(e) = pass(&board, &ctx, &project, &mut linked, false) {
            crate::server::log(&format!(
                "sync {} {}: {}",
                project.id,
                linked.provider.word(),
                e.message
            ));
        }
    }
}
