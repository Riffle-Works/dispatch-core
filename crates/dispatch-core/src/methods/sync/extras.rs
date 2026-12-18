//! Linear work a person asks for: export tasks that are not in Linear yet
//! (only the ones named, or all that qualify, never past the workspace's
//! room), import every issue, and the coverage and capacity reports.
//! Operator only.

use integrate::containers::{ContainerSummary, Containers};
use integrate::engine::{Local, Pass, Summary};
use integrate::export::{self, Capacity, Coverage, ExportPlan, Scope};
use integrate::http::Network;
use integrate::linear::Linear;
use integrate::tracker::Provider;
use integrate::workspace::Workspace;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::local::BoardLocal;
use super::run::{Remote, check_role, linear_clients};
use super::store::{self, Linked};
use super::tools::{connection, failed};
use crate::homes::status_model;
use crate::methods::project::Project;
use crate::methods::task::board::Board;
use integrate::engine::Acting;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProjectParams {
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ImportParams {
    project: String,
    /// Read Linear and answer what would come over, changing nothing.
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CapacityParams {
    project: String,
    /// The workspace's issue limit, when its plan cannot be read.
    limit: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExportParams {
    pub project: String,
    /// The tasks to send. Left out, every task that qualifies.
    #[serde(default)]
    pub ids: Option<Vec<String>>,
    /// `open` (default) leaves finished tasks; `all` sends them too.
    #[serde(default)]
    pub scope: Scope,
    /// The workspace's issue limit, when its plan cannot be read (or to
    /// keep room spare).
    pub limit: Option<u64>,
    /// Say what would be sent, and send nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// What an export did, or would do.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub dry_run: bool,
    pub capacity: Capacity,
    /// What was (or would be) sent, and what was left with the reason.
    pub plan: ExportPlan,
    pub summary: Option<Summary>,
    pub containers: Option<ContainerSummary>,
}

fn tasks_of(local: &mut BoardLocal<'_>) -> Result<Vec<integrate::engine::LocalTask>, RpcError> {
    local.tasks().map_err(RpcError::internal)
}

/// Export through `remote`, keeping the connection's bookkeeping.
pub fn export_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    workspace: &dyn Workspace,
    p: &ExportParams,
) -> Result<Exported, RpcError> {
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
        elsewhere: std::collections::BTreeMap::new(),
    };
    let capacity = export::capacity(&workspace.counts().map_err(|e| failed(&e))?, p.limit);
    let tasks = tasks_of(&mut local)?;
    let mapping = linked.settings.mapping.clone();
    let plan = export::plan(
        &tasks,
        Provider::Linear,
        &model,
        p.ids.as_deref(),
        p.scope,
        mapping.containers,
        capacity.room,
    );
    if p.dry_run {
        return Ok(Exported {
            dry_run: true,
            capacity,
            plan,
            summary: None,
            containers: None,
        });
    }
    let now = kernel::now_ms();
    let mut containers = None;
    if !plan.containers.is_empty() {
        let mut cs = ContainerSummary::default();
        let mut run = Containers {
            local: &mut local,
            workspace,
            state: &mut linked.state,
            now_ms: now,
            people: &linked.settings.mapping.people,
        };
        if run.state.containers_from.is_none() {
            run.state.containers_from = Some(integrate::engine::iso(now));
        }
        for id in &plan.containers {
            let all = run.local.tasks().map_err(RpcError::internal)?;
            if let Some(t) = all.iter().find(|t| &t.id == id).cloned()
                && let Err(e) = run.create_remote(&all, &t, &mut cs)
            {
                cs.errors.push(e);
            }
        }
        containers = Some(cs);
    }
    let mut errors = Vec::new();
    let mapping = super::run::mapping_for(linked, remote.tracker, &mut errors);
    let mut summary = Pass {
        local: &mut local,
        tracker: remote.tracker,
        model: &model,
        mapping: &mapping,
        state: &mut linked.state,
        now_ms: now,
        person: remote.person,
    }
    .export(&plan.issues);
    summary.errors.extend(errors);
    ctx.kernel
        .write(|w| store::finish(w.conn(), linked, &summary, now))?;
    Ok(Exported {
        dry_run: false,
        capacity,
        plan,
        summary: Some(summary),
        containers,
    })
}

/// Import every issue (and project and milestone) through `remote`.
pub fn import_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
) -> Result<Summary, RpcError> {
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
        elsewhere: super::local::links_elsewhere(board, ctx, linked),
    };
    let now = kernel::now_ms();
    let containers = match remote.workspace {
        Some(workspace) if linked.settings.mapping.containers => Some(
            Containers {
                local: &mut local,
                workspace,
                state: &mut linked.state,
                now_ms: now,
                people: &linked.settings.mapping.people,
            }
            .run(true),
        ),
        _ => None,
    };
    let mut errors = Vec::new();
    let mapping = super::run::mapping_for(linked, remote.tracker, &mut errors);
    let mut summary = Pass {
        local: &mut local,
        tracker: remote.tracker,
        model: &model,
        mapping: &mapping,
        state: &mut linked.state,
        now_ms: now,
        person: None,
    }
    .import();
    summary.errors.extend(errors);
    summary.containers = containers;
    ctx.kernel
        .write(|w| store::finish(w.conn(), linked, &summary, now))?;
    Ok(summary)
}

/// Coverage of a project's board against its Linear connection.
pub fn coverage_of(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &Linked,
) -> Result<Coverage, RpcError> {
    let model = status_model(std::path::Path::new(&project.path))?;
    let mut local = BoardLocal {
        board,
        ctx,
        project,
        model: &model,
        elsewhere: std::collections::BTreeMap::new(),
    };
    let tasks = tasks_of(&mut local)?;
    Ok(export::coverage(
        &tasks,
        Provider::Linear,
        &linked.state,
        linked.settings.mapping.containers,
    ))
}

/// Run `f` with the project's Linear clients, as the network gives them:
/// the connection's client is also the workspace.
pub(super) fn over_network<T>(
    board: &Board,
    ctx: &Ctx<'_>,
    p: &str,
    write: bool,
    f: impl FnOnce(&Project, &mut Linked, Remote<'_>, &Linear<Network>) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    let project = Board::project(ctx, p)?;
    if write {
        check_role(board, ctx, &project)?;
    }
    let mut linked = connection(ctx, &project)?;
    let mut errors = Vec::new();
    let (client, person) = linear_clients(board, &linked, &mut errors)?;
    let remote = Remote {
        tracker: &client,
        workspace: Some(&client),
        person: person
            .as_ref()
            .map(|(c, actor)| Acting { actor, tracker: c }),
    };
    f(&project, &mut linked, remote, &client)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "linear.export",
            "Send tasks that are not in Linear yet: the ones named, or every one that \
             qualifies.\n\nLinking never sends existing tasks; this does, and only these. It \
             stops at the workspace's room (250 issues not archived on the Free plan) and lists \
             every task it left, with the reason. --dry-run sends nothing.",
            move |ctx: &Ctx<'_>, p: ExportParams| {
                over_network(
                    &b,
                    ctx,
                    &p.project,
                    !p.dry_run,
                    |project, linked, remote, ws| {
                        export_with(&b, ctx, project, linked, remote, ws, &p)
                    },
                )
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "linear.import",
            "Bring the connected Linear team onto the board: people (by email), labels and \
             groups, statuses, cycles, projects, milestones, initiatives, every issue with \
             its number, relations, sub-issues, links and comments, and the team's documents \
             as nested docs linked to their project's or initiative's task. Sends nothing; \
             running it again makes nothing new. --dry-run reads Linear, changes nothing, and \
             lists what would come over.\n\nOne import runs at a time and keeps to half a \
             core: it writes a page at a time, and Linear's rate limit or a network failure \
             pauses it, then it tries again. `linear import status` (and the \
             `linear.import.progress` event, at most twice a second) says how far it is; \
             `linear import cancel` stops it.",
            move |ctx: &Ctx<'_>, p: ImportParams| {
                over_network(
                    &b,
                    ctx,
                    &p.project,
                    !p.dry_run,
                    |project, linked, remote, ws| {
                        if p.dry_run {
                            return super::cutover::dry_import(&b, ctx, project, linked, ws);
                        }
                        super::cutover::followed(&b, ctx, project, linked, remote, ws, |w| {
                            ws.watch(w);
                        })
                    },
                )
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "linear.coverage",
            "What of the board is mirrored in Linear, and why each task that is not, is not.",
            move |ctx: &Ctx<'_>, p: ProjectParams| {
                let project = Board::project(ctx, &p.project)?;
                let linked = connection(ctx, &project)?;
                coverage_of(&b, ctx, &project, &linked)
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "linear.capacity",
            "How full the Linear workspace is: issues per team, the plan's limit, the room \
             left, and what archiving closed issues would free.",
            move |ctx: &Ctx<'_>, p: CapacityParams| {
                over_network(&b, ctx, &p.project, false, |_, _, _, ws| {
                    Ok(export::capacity(
                        &ws.counts().map_err(|e| failed(&e))?,
                        p.limit,
                    ))
                })
            },
        )
        .cli_fills(&["project"]),
    );
}
