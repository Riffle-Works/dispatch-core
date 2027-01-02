//! Watches: run a command every so often (or follow a run) and be told when
//! it changes, instead of polling or forgetting. "Tell me when CI goes
//! green" is a watch whose command exits 0 once it is.
//!
//! A watch reports to the Overseer (a line in its person's conversation
//! that wakes a turn) or to a run (a firing its agent hears); either way
//! what it saw arrives fenced as data. Its command runs as the person,
//! outside any agent's sandbox, so it never runs before they approve it:
//! made by them (the CLI or the app), or approved through a gate that
//! shows the whole command.

mod fire;
pub mod rules;
mod start;
mod store;
mod worker;

use kernel::methods::{Access, Ctx, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) use fire::fenced_as;
pub use rules::Until;
pub use start::approved;
pub use worker::start as start_worker;

use crate::methods::task::board::Board;

/// What a watch that follows a run fires on, with no command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OnRun {
    /// The run to follow.
    pub run: String,
    /// The states that fire it, such as `ready`, `pr-open`, `landed` or
    /// `failed`; it fires once, when the run first reaches one.
    pub states: Vec<String>,
}

/// What a watch is. The Overseer's approval gate carries it whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Spec {
    pub id: String,
    pub title: String,
    /// The shell command it polls; none when it follows a run (`on`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<OnRun>,
    pub every_secs: u32,
    pub until: Until,
    pub expires_in_mins: f64,
    /// `overseer`, or the run it reports to.
    #[serde(rename = "for")]
    pub target: String,
    /// The project, by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Where the command runs: the project's folder, or the run's worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// A watch, as clients see it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    pub id: String,
    pub title: String,
    pub command: Option<String>,
    pub on: Option<OnRun>,
    pub every_secs: u32,
    pub until: Until,
    /// `overseer`, or the run it reports to.
    #[serde(rename = "for")]
    pub target: String,
    pub project: Option<String>,
    /// What it watches, in a few words, by name.
    pub what: String,
    /// `asking` (waiting on its person's approval), `active` or `ended`.
    pub state: String,
    /// Who allowed it: `person`, `gate`, `run-policy` or `no-shell`.
    pub approved: Option<String>,
    /// Why it ended.
    pub ended: Option<String>,
    pub started_at_ms: i64,
    pub expires_at_ms: Option<i64>,
    /// How many times it fired.
    pub fired: u32,
    pub last_fired_ms: Option<i64>,
    /// What it said when it last fired.
    pub last_text: Option<String>,
}

/// What `watch.changed` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedEvent {
    pub watch: Watch,
}

/// What `watch.fired` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FiredEvent {
    pub watch: Watch,
    /// What it saw: the command's output, at most 2 KB, its end kept.
    pub text: String,
    pub at_ms: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StartParams {
    /// The project whose folder the command runs in: its name or id. Left
    /// out with one project, that one; a run's watch runs in its worktree.
    pub project: Option<String>,
    /// What it watches, for a person: "CI on main".
    pub title: String,
    /// The shell command to poll, run with the platform shell.
    pub command: Option<String>,
    /// Instead of a command: fire when a run reaches one of `states`.
    pub on: Option<OnRun>,
    /// Seconds between polls: at least 10, 30 when left out.
    pub every_secs: Option<u32>,
    /// `exit-zero` (fire once, when the command first exits 0; the
    /// default), `output-changes` (fire whenever its output differs from
    /// the last poll's) or `each-line` (the command runs on; each new line
    /// fires).
    pub until: Option<String>,
    /// Minutes until it ends on its own: 60 when left out, at most a day.
    pub expires_in_mins: Option<f64>,
    /// Who is told: `overseer` (the default), or a run by id. A run's own
    /// watches always tell that run.
    #[serde(rename = "for")]
    pub target: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub watch: Watch,
    /// Whether it waits on its person's approval: say so, never that it
    /// is watching. `watch.state` is `active` once it is.
    pub queued: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    /// Also the last day's ended watches.
    #[serde(default)]
    ended: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Watches {
    watches: Vec<Watch>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StopParams {
    id: String,
}

fn list(ctx: &Ctx<'_>, p: &ListParams) -> Result<Watches, RpcError> {
    let mine = start::who(ctx)?;
    let rows = ctx.kernel.read(|c| store::list(c, p.ended))?;
    Ok(Watches {
        watches: rows
            .iter()
            .filter(|r| mine.may_see(&r.spec))
            .map(store::Row::view)
            .collect(),
    })
}

fn stop(ctx: &Ctx<'_>, p: &StopParams) -> Result<Watch, RpcError> {
    let mine = start::who(ctx)?;
    ctx.kernel.write(|w| {
        let r = store::find(w.conn(), &p.id)?;
        if !mine.may_see(&r.spec) {
            return Err(RpcError::not_found(format!("no watch `{}`", p.id)));
        }
        store::end(w, &p.id, "stopped")?;
        Ok(store::find(w.conn(), &p.id)?.view())
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(store::MIGRATIONS);
    table.add_snapshot(snapshot("watches", |conn| {
        Ok(store::list(conn, false)?
            .iter()
            .map(store::Row::view)
            .collect::<Vec<Watch>>())
    }));
    table.add_event(event::<ChangedEvent>(
        "watch.changed",
        "A watch started, was approved, or ended.",
        "Replace the element of `watches` whose `id` matches `watch.id`, or append it; \
         remove it once its `state` is `ended`.",
    ));
    table.add_event(event::<FiredEvent>(
        "watch.fired",
        "A watch saw what it waits for. Its Overseer or run is told as well.",
        "Replace the element of `watches` whose `id` matches `watch.id`; show `text` as \
         what it saw.",
    ));
    let b = board.clone();
    table.add(
        method(
            "watch.start",
            "Watch something and be told when it changes: run `command` every `everySecs` \
             until it exits 0, whenever its output changes, or on each new line; or follow \
             a run (`on`) until it reaches a state.\n\nIt tells the Overseer (a line in its \
             person's conversation, which starts a turn) or a run (mail its agent hears). \
             A command runs as the person, outside any agent's sandbox, so it starts only \
             once they allow it: at once when they call this themselves; otherwise through \
             a gate that shows them the whole command, whatever a run's mode. A watch with \
             no command starts at once when it tells whoever made it. `queued` says it \
             waits on them. It ends when it expires, when its condition is met, when \
             stopped, or when its run ends.",
            move |ctx, p: StartParams| start::start(&b, ctx, &p),
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "watch.list",
            "The watches that are on or waiting on approval; a run sees its own.",
            |ctx, p: ListParams| list(ctx, &p),
        )
        .reads()
        .access(Access::Session),
    );
    table.add(
        method("watch.stop", "Stop a watch.", |ctx, p: StopParams| {
            stop(ctx, &p)
        })
        .positional(&["id"])
        .access(Access::Session),
    );
}
