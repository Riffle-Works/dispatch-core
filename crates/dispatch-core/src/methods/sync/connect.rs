//! Connecting a project to Linear or GitHub, seeing how its sync is doing,
//! running a pass now, and working with pull requests.

use std::collections::BTreeMap;

use integrate::engine::Summary;
use integrate::github::Github;
use integrate::http::{Http, Network};
use integrate::map::{Mapping, Unmapped};
use integrate::pr::{PullRequest, Review};
use integrate::state::Conflict;
use integrate::tracker::Provider;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::connect_auth::{check_sign_in, credentials};
use super::github_defaults::{Here, Machine};
use super::store::{self, Linked, Settings};
use super::{run, signed};
use crate::methods::task::board::Board;
use crate::team::store::Secrets;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct ConnectParams {
    project: String,
    pub(super) provider: Provider,
    /// A Linear personal API key, or a GitHub token. Kept in this
    /// machine's database; never shown again and never sent to a teammate.
    /// Linear without one: the operator's own sign-in (`linear signIn`),
    /// read at each use and never copied here. GitHub without one: the
    /// operator's `gh` sign-in (`gh auth token`), kept here the same way.
    pub(super) token: Option<String>,
    /// Linear: the team's key (`ENG`), name or id. Left out, the only
    /// team; with several, the refusal lists them.
    pub(super) team: Option<String>,
    /// GitHub: `owner/name`. Left out, the one the project's `origin` names.
    pub(super) repo: Option<String>,
    /// Dispatch status → Linear state name. A status sharing a state's name
    /// needs no entry; one with neither is reported, never guessed.
    #[serde(default)]
    statuses: BTreeMap<String, String>,
    /// The team's state names, when known.
    #[serde(default)]
    states: Vec<String>,
    /// Dispatch assignee (`human:<name>`) → Linear user id or GitHub login.
    #[serde(default)]
    people: BTreeMap<String, String>,
    /// Post the board's new comments to the service (off by default).
    #[serde(default)]
    push_comments: bool,
    /// Linear: make the labels a task carries that the team lacks (on by
    /// default). Off, such a label is reported instead.
    create_labels: Option<bool>,
    /// Linear: keep projects and milestones in step with the board's
    /// `project` and `milestone` tasks, and each issue's place in them (on
    /// by default). Like issues, those already there are only linked.
    containers: Option<bool>,
    /// Seconds between passes; 30 at least, 30 by default.
    interval_sec: Option<u32>,
    /// GitHub: make a review task for each open pull request.
    #[serde(default)]
    review_pulls: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProjectParams {
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProviderParams {
    project: String,
    provider: Provider,
    /// Copy every issue on the first pass, instead of only linking.
    #[serde(default)]
    import: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PullParams {
    project: String,
    /// The pull request's number. Left out, `pr.list` lists open ones.
    number: Option<u64>,
    /// A comment, or a review's text.
    body: Option<String>,
    /// For a review: `approve`, `request-changes` or `comment`.
    review: Option<Review>,
}

/// A connection as the API shows it: never its token.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConnectionView {
    project: String,
    provider: Provider,
    settings: Settings,
    last: Option<Summary>,
    last_ms: i64,
    /// What could not be mapped, until someone maps it.
    unmapped: Vec<Unmapped>,
    conflicts: Vec<Conflict>,
    /// What stops passes until someone acts, such as a signed-out
    /// operator whose sign-in the connection uses.
    problem: Option<String>,
    /// Who can read what is synced.
    notice: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ConnectionList {
    connections: Vec<ConnectionView>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PullAnswer {
    pulls: Vec<PullRequest>,
    diff: Option<String>,
    done: bool,
}

fn notice(provider: Provider) -> String {
    match provider {
        Provider::Linear => "Tasks synced to Linear are readable by Linear and by everyone who can see that team there.".into(),
        Provider::Github => "Tasks synced to GitHub Issues are readable by GitHub and by everyone who can see that repository.".into(),
    }
}

fn view(l: Linked, secrets: &Secrets) -> Result<ConnectionView, RpcError> {
    Ok(ConnectionView {
        problem: signed::problem(secrets, &l)?,
        notice: notice(l.provider),
        project: l.project,
        provider: l.provider,
        settings: l.settings,
        last: l.last,
        last_ms: l.last_ms,
        unmapped: l.state.unmapped,
        conflicts: l.state.conflicts,
    })
}

/// Connect a project, asking Linear through `http` when a team must be
/// looked up, and `machine` for what GitHub needs and was not given.
pub(super) fn connect_with(
    ctx: &Ctx<'_>,
    secrets: &Secrets,
    http: &dyn Http,
    machine: &dyn Machine,
    p: ConnectParams,
) -> Result<ConnectionView, RpcError> {
    check_sign_in(ctx, &p)?;
    let project = Board::project(ctx, &p.project)?;
    let found = credentials(secrets, http, machine, &project, &p)?;
    let settings = Settings {
        team: found.team,
        repo: found.repo,
        mapping: Mapping {
            statuses: p.statuses,
            states: p.states,
            people: p.people,
            push_comments: p.push_comments,
            create_labels: p.create_labels.unwrap_or(true),
            containers: p.containers.unwrap_or(true),
            state_types: Vec::new(),
        },
        interval_sec: p
            .interval_sec
            .unwrap_or(store::MIN_INTERVAL_SEC)
            .max(store::MIN_INTERVAL_SEC),
        review_pulls: p.review_pulls,
        sign_in: found.sign_in,
    };
    ctx.kernel
        .write(|w| store::save(w.conn(), &project.id, p.provider, &found.token, &settings))?;
    let linked = ctx
        .kernel
        .read(|conn| store::one(conn, &project.id, p.provider))?;
    linked
        .map(|l| view(l, secrets))
        .transpose()?
        .ok_or_else(|| RpcError::internal("the connection was not kept"))
}

fn github(ctx: &Ctx<'_>, project: &str) -> Result<Github<Network>, RpcError> {
    let project = Board::project(ctx, project)?;
    let linked = ctx
        .kernel
        .read(|conn| store::one(conn, &project.id, Provider::Github))?
        .ok_or_else(|| {
            let command = runner::forge::connect_command(&project.id);
            RpcError::not_found("this project is not connected to GitHub")
                .hint(format!("Run `{command}`."))
        })?;
    let repo = linked.settings.repo.unwrap_or_default();
    Ok(Github::new(Network::default(), &linked.token, &repo))
}

fn pulls(ctx: &Ctx<'_>, p: &PullParams, what: &str) -> Result<PullAnswer, RpcError> {
    let client = github(ctx, &p.project)?;
    let failed = |e: integrate::tracker::TrackerError| {
        RpcError::new(kernel::rpc::ErrorKind::Unavailable, e.message)
    };
    let need = || {
        p.number
            .ok_or_else(|| RpcError::invalid_params("name the pull request with --number"))
    };
    let mut answer = PullAnswer {
        pulls: Vec::new(),
        diff: None,
        done: false,
    };
    match what {
        "list" => answer.pulls = client.pulls("open").map_err(failed)?,
        "diff" => answer.diff = Some(client.diff(need()?).map_err(failed)?),
        "comment" => {
            let body = p
                .body
                .as_deref()
                .ok_or_else(|| RpcError::invalid_params("a comment needs --body"))?;
            client.comment_on_pull(need()?, body).map_err(failed)?;
            answer.done = true;
        }
        _ => {
            let review = p
                .review
                .ok_or_else(|| RpcError::invalid_params("a review needs --review"))?;
            client
                .review(need()?, review, p.body.as_deref().unwrap_or(""))
                .map_err(failed)?;
            answer.done = true;
        }
    }
    Ok(answer)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "integrate.connect",
            "Connect a project to Linear or GitHub Issues.\n\nLinear needs no token once you \
             have run `linear signIn`: the connection uses your sign-in at each use. --team takes \
             a key (ENG), name or id, and may be left out when the workspace has one team. Then \
             `linear import` copies existing issues, if you want them.\n\nGitHub needs neither \
             --repo nor --token when the project's `origin` is on GitHub and you are signed in \
             to `gh`.\n\nNothing is sent until \
             a pass runs, and the first pass only links: it copies nothing either way. A synced \
             task is readable by that service.",
            move |ctx, p: ConnectParams| {
                connect_with(ctx, &b.links.secrets(), &Network::default(), &Here, p)
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method("integrate.status", "How a project's sync is doing: its connections, last pass, conflicts, what could not be mapped, and any problem that stops it (such as a signed-out Linear sign-in).", move |ctx, p: ProjectParams| {
            let project = Board::project(ctx, &p.project)?;
            let secrets = b.links.secrets();
            let connections = ctx.kernel.read(|conn| store::list(conn, Some(&project.id)))?.into_iter().map(|l| view(l, &secrets)).collect::<Result<_, _>>()?;
            Ok(ConnectionList { connections })
        })
        .cli_fills(&["project"]),
    );
    table.add(
        method(
            "integrate.disconnect",
            "Forget a project's connection, its token included.",
            |ctx, p: ProviderParams| {
                let project = Board::project(ctx, &p.project)?;
                if !ctx
                    .kernel
                    .write(|w| store::remove(w.conn(), &project.id, p.provider))?
                {
                    return Err(RpcError::not_found(format!(
                        "this project is not connected to {}",
                        p.provider.word()
                    )));
                }
                Ok(ConnectionList {
                    connections: Vec::new(),
                })
            },
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "integrate.sync",
            "Run a sync pass now. Only the core the project names as its syncer may.",
            move |ctx, p: ProviderParams| {
                let project = Board::project(ctx, &p.project)?;
                run::check_role(&b, ctx, &project)?;
                let mut linked = ctx
                    .kernel
                    .read(|conn| store::one(conn, &project.id, p.provider))?
                    .ok_or_else(|| {
                        RpcError::not_found(format!(
                            "this project is not connected to {}",
                            p.provider.word()
                        ))
                    })?;
                // Asked for now: look at Linear's initiatives again too.
                linked.state.initiatives_at_ms = None;
                run::pass(&b, ctx, &project, &mut linked, p.import)
            },
        )
        .cli_fills(&["project"]),
    );
    for (name, doc) in [
        ("pr.list", "List the repository's open pull requests."),
        ("pr.diff", "Read a pull request's diff."),
        ("pr.comment", "Comment on a pull request."),
        (
            "pr.review",
            "Review a pull request: approve, request changes, or comment.",
        ),
    ] {
        let what = name.trim_start_matches("pr.");
        table.add(
            method(name, doc, move |ctx, p: PullParams| pulls(ctx, &p, what))
                .cli_fills(&["project"]),
        );
    }
}
