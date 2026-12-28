//! Running sync passes: one now (`integrate.sync`), or every due one on a
//! timer while the core runs. Only the core the project's line names as
//! its syncer runs passes for it.

use home::model::StatusModel;
use integrate::containers::{ContainerSummary, Containers};
use integrate::engine::{Acting, Local, Pass, Summary, iso};
use integrate::github::Github;
use integrate::http::{Http, Network};
use integrate::initiatives::Initiatives;
use integrate::linear::Linear;
use integrate::pr;
use integrate::tracker::{Provider, Tracker};
use integrate::workspace::Workspace;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::Value;

use super::github_links;
use super::local::BoardLocal;
use super::role::core_id;
use super::store::{self, Linked};
use super::{person, signed};
use crate::homes::{project_config, status_model};
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

/// Refuse unless this core is the project's syncer.
pub fn check_role(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<(), RpcError> {
    let me = ctx.kernel.write(|w| core_id(w.conn()))?;
    let syncer = board.read_replica(project, |log| Ok(log.state().syncer.clone()))?;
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

/// The service a pass talks to: the tracker, Linear's workspace when it is
/// Linear (for projects and milestones), and the signed-in person.
#[derive(Clone, Copy)]
pub struct Remote<'a> {
    pub tracker: &'a dyn Tracker,
    pub workspace: Option<&'a dyn Workspace>,
    pub person: Option<Acting<'a>>,
}

impl std::fmt::Debug for Remote<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("person", &self.person)
            .finish_non_exhaustive()
    }
}

/// The connection's mapping with the service's typed states, read now, so
/// a status with no entry maps by its type.
pub fn mapping_for(
    linked: &Linked,
    tracker: &dyn Tracker,
    errors: &mut Vec<String>,
) -> integrate::map::Mapping {
    let mut mapping = linked.settings.mapping.clone();
    match tracker.states() {
        Ok(states) => mapping.state_types = states,
        Err(e) => errors.push(format!("states: {e}")),
    }
    mapping
}

/// Projects, milestones and initiatives: what the board keeps besides
/// issues. `None` when the connection leaves them out of step.
pub fn containers_with(
    local: &mut BoardLocal<'_>,
    linked: &mut Linked,
    workspace: Option<&dyn Workspace>,
    now: i64,
    import: bool,
) -> Option<ContainerSummary> {
    let workspace = workspace?;
    let keeps = linked.settings.mapping.containers;
    let mut summary = keeps.then(|| {
        Containers {
            local: &mut *local,
            workspace,
            state: &mut linked.state,
            now_ms: now,
            people: &linked.settings.mapping.people,
        }
        .run(import)
    });
    // An import brings initiatives whatever the sync keeps in step after.
    if keeps || import {
        Initiatives {
            local,
            workspace,
            state: &mut linked.state,
            team: linked.settings.team.as_deref().unwrap_or(""),
            now_ms: now,
        }
        .run(import, summary.get_or_insert_default());
    }
    summary
}

/// Run one pass over a connection against the given service, and keep its
/// bookkeeping. Projects and milestones go first, so issues find them.
/// The caller has checked the sync role.
pub fn pass_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    remote: Remote<'_>,
    import: bool,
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
    let containers = containers_with(&mut local, linked, remote.workspace, now, import);
    let mut errors = Vec::new();
    let mapping = mapping_for(linked, remote.tracker, &mut errors);
    let mut summary = Pass {
        local: &mut local,
        tracker: remote.tracker,
        model: &model,
        mapping: &mapping,
        state: &mut linked.state,
        now_ms: now,
        person: remote.person,
    }
    .run(import);
    summary.errors.extend(errors);
    summary.containers = containers;
    ctx.kernel
        .write(|w| store::finish(w.conn(), linked, &summary, now))?;
    super::watch::notify(ctx, project, linked.provider, &summary);
    Ok(summary)
}

/// Linear's client for a connection, and the signed-in person's with the
/// board actor that is them.
pub type Clients = (Linear<Network>, Option<(Linear<Network>, String)>);

/// Linear's client for a connection, and the signed-in person's.
pub fn linear_clients(
    board: &Board,
    linked: &Linked,
    errors: &mut Vec<String>,
) -> Result<Clients, RpcError> {
    let team = linked
        .settings
        .team
        .clone()
        .ok_or_else(|| RpcError::invalid_params("this connection has no team"))?;
    let (secrets, now) = (board.links.secrets(), kernel::now_ms());
    let auth = signed::auth(&secrets, &Network::default(), linked, now)?;
    let client = Linear::new(Network::default(), &auth, &team);
    // A connection on the operator's sign-in already acts as them.
    if linked.settings.sign_in {
        return Ok((client, None));
    }
    let person = person::current(&secrets, &Network::default(), now, errors)?
        .map(|r| (Linear::new(Network::default(), &r.auth(), &team), r.actor));
    Ok((client, person))
}

/// Run one pass now, over the network.
pub fn pass(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linked: &mut Linked,
    import: bool,
) -> Result<Summary, RpcError> {
    match linked.provider {
        Provider::Linear => {
            let mut errors = Vec::new();
            let (client, person) = linear_clients(board, linked, &mut errors)?;
            let remote = Remote {
                tracker: &client,
                workspace: Some(&client),
                person: person
                    .as_ref()
                    .map(|(c, actor)| Acting { actor, tracker: c }),
            };
            let mut summary = pass_with(board, ctx, project, linked, remote, import)?;
            summary.errors.extend(errors);
            Ok(summary)
        }
        Provider::Github => {
            let repo = linked
                .settings
                .repo
                .clone()
                .ok_or_else(|| RpcError::invalid_params("this connection has no repository"))?;
            let client = Github::new(Network::default(), &linked.token, &repo);
            let remote = Remote {
                tracker: &client,
                workspace: None,
                person: None,
            };
            let mut summary = pass_with(board, ctx, project, linked, remote, import)?;
            let path = std::path::Path::new(&project.path);
            let model = status_model(path)?;
            let mut local = BoardLocal {
                board,
                ctx,
                project,
                model: &model,
                elsewhere: std::collections::BTreeMap::new(),
            };
            if linked.settings.review_pulls {
                review_pulls(&client, &mut local, &model, kernel::now_ms(), &mut summary);
            }
            let config = project_config(path)?;
            if config.get("githubLinks") != Some(&Value::Bool(false)) {
                let key = crate::methods::task::keys::project_key(project)?;
                let s = &mut summary;
                github_links::link_pulls(&client, &mut local, &key, &config, &model, s);
                github_links::link_commits(&client, &mut local, &key, s);
            }
            Ok(summary)
        }
    }
}

/// Every due pass this core should run: called on a timer by the server.
pub fn run_due(kernel: &Kernel, board: &Board) {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    let board = board.clone();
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
