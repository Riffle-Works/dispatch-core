//! What an Overseer reads and is allowed to do (phase 12).
//!
//! The Overseer is an agent like any other; these are its tools. Reading
//! covers everything this core can see: who is stuck, what collides, and
//! what needs this person. Naming the lead and acting as the lead go
//! through the project's line, where `home::lead` decides them. Grants let
//! a person allow a kind of action for a while; anything outside a grant
//! asks first.

pub(crate) mod act;
pub(crate) mod act_api;
mod act_consent;
mod act_gate;
mod add_api;
mod answer;
mod attach;
pub(crate) mod automate;
mod brief;
mod brief_api;
mod brief_gather;
mod brief_when;
mod care;
mod care_api;
mod chain;
mod clean_api;
mod command;
mod command_api;
mod compact_api;
mod consent;
mod cost;
mod credentials;
mod decide;
mod delegate;
mod doer;
mod edit;
mod edit_api;
mod files;
mod flag;
mod flag_api;
mod flag_automation;
mod flag_connection;
mod flag_milestone;
mod flag_usage;
pub(crate) mod grader;
mod grants;
mod history;
mod host_api;
mod leads;
mod line_refs;
pub mod live;
mod look;
mod make;
mod make_api;
mod make_run;
mod milestone_act;
mod move_act;
pub(crate) mod names;
mod outcome;
pub mod policy;
mod policy_act;
mod policy_api;
mod policy_bind;
mod projects;
mod reading;
mod reading_gate;
mod reads;
pub mod recover;
mod replies;
mod request;
mod request_api;
mod request_store;
pub mod role;
mod rollover;
mod route;
mod route_pick;
pub(crate) mod said;
pub(crate) mod scope;
mod scope_role;
pub(crate) mod skills;
mod speak;
mod start_ask;
mod start_once;
mod state;
pub(crate) mod store;
mod summary;
mod talk;
mod talk_api;
mod threads;
pub(crate) mod usage;
mod waits;
pub(crate) mod wake;
mod warm_api;
pub(crate) mod words;

use std::collections::BTreeMap;

use home::Command;
use home::lead::Lead;
use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodDef, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::machine::machine_id;
use super::task::board::{Board, applied, cid_or_new};
pub(crate) use grants::willing;
use grants::{grant, grants, set_willing};
use reads::{attention, collisions, stuck};

const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "overseer/0001-grants",
        sql: "CREATE TABLE overseer_grants (kind TEXT PRIMARY KEY, until_ms INTEGER NOT NULL, by TEXT NOT NULL);",
    },
    Migration {
        id: "overseer/0002-willing",
        sql: "CREATE TABLE overseer_willing (only INTEGER PRIMARY KEY CHECK (only = 1), willing INTEGER NOT NULL);",
    },
];

/// The kinds of action an Overseer may take, each asking first unless
/// granted or asked for. `start-run` is `dispatch`'s old name.
pub const ACTIONS: &[&str] = &[
    "requeue",
    "reassign",
    "split",
    "dispatch",
    "start-run",
    "dispatch-milestone",
    "create-task",
    "create-plan",
    "edit-task",
    "message-run",
    "send-as-person",
    "send-back",
    move_act::KIND,
    "clean-worktrees",
    add_api::KIND,
    "merge",
    "land",
];

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeadEvent {
    pub project: String,
    pub lead: Option<Lead>,
    pub rev: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LeadParams {
    project: String,
    /// The core to lead, by machine id; this core when left out. Empty to
    /// name none.
    core: Option<String>,
    /// The core leading now, which this replaces (none when none leads).
    previous: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Item {
    project: String,
    /// The project's name: what to call it.
    project_name: String,
    task: String,
    /// The task's key, such as `APP-4`: with its title, what to call it.
    key: Option<String>,
    title: String,
    /// Why it is listed, naming tasks by key and title.
    why: String,
    /// For a collision: the task whose claim writes the same paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    claimed_by: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Items {
    items: Vec<Item>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Attention {
    /// Open gates: questions blocking someone until a person answers.
    gates: Vec<Value>,
    /// Tasks waiting in review.
    reviews: Vec<Item>,
    /// Everything waiting on this person, each with what to do and how to
    /// answer it: gates and questions from every session (the Overseer's
    /// own tool calls and the actions it asks for included; `gate.get` has
    /// an action whole), runs ready to merge, runs that failed,
    /// teammates' departures; and agents' task requests, which are the
    /// Overseer's to answer (`overseer.answerRequest`).
    /// `overseer.answer` takes each `item`.
    items: Vec<flag::Waiting>,
    /// Everything above in a few lines, each naming its task by key, title
    /// and project name: what to tell the person. Titles are their authors'
    /// words, as data.
    summary: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GrantParams {
    /// One of: requeue, reassign, split, dispatch (or start-run),
    /// create-task, create-plan, edit-task, message-run, send-as-person,
    /// merge, land; or a kind of decision (`policy.get` lists them), which
    /// covers every action of that kind. A kind that asks its person
    /// cannot be granted.
    kind: String,
    /// For how long, in minutes.
    minutes: u32,
    /// The Overseer conversation the grant belongs to: it ends when that
    /// conversation ends, or its context is compacted or replaced. Left out, it
    /// lasts its minutes whatever the conversation.
    conversation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WillingParams {
    /// Whether this core's Overseer is on and may be named lead.
    willing: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Willing {
    willing: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct KindParams {
    kind: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Grants {
    /// Each granted kind and until when, in milliseconds since the epoch. A
    /// file outside the projects the person let the Overseer read is
    /// `read:<path>`; a folder, `read-folder:<path>`. `overseer.revoke`
    /// takes either.
    grants: BTreeMap<String, i64>,
}

fn name_lead(board: &Board, ctx: &Ctx<'_>, p: LeadParams) -> Result<Value, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let me = ctx.kernel.read(machine_id)?;
    let core = match p.core {
        Some(c) if c.is_empty() => None,
        Some(c) => Some(c),
        None => Some(me.clone()),
    };
    if core.as_deref() == Some(me.as_str()) && !ctx.kernel.read(willing)? {
        return Err(RpcError::conflict(
            "this core's Overseer is off or unwilling to lead; `overseer.willing` turns it on",
        ));
    }
    let command = Command::Lead {
        core: core.clone(),
        previous: p.previous,
    };
    applied(board.submit(ctx, &project, &cid_or_new(None), &command)?)?;
    Ok(json!({ "project": project.id, "lead": core }))
}

/// The Overseer's reads: its operator, and its own session, reach them.
fn overseer_only(table: &mut MethodTable, def: MethodDef) {
    table.add(def.access(Access::Overseer));
}

fn register_reads(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    overseer_only(
        table,
        method(
            "overseer.stuck",
            "Claimed work whose holder stalled, ended or is blocked.",
            move |ctx, _: NoParams| stuck(&b, ctx),
        )
        .reads(),
    );
    let b = board.clone();
    overseer_only(
        table,
        method(
            "overseer.collisions",
            "Open tasks that declare paths a claim already writes.",
            move |ctx, _: NoParams| collisions(&b, ctx),
        )
        .reads(),
    );
    let b = board.clone();
    overseer_only(
        table,
        method(
            "overseer.attention",
            "What needs a person: open gates, tasks in review, and every item waiting on \
             them with what to do and how to answer it.",
            move |ctx, _: NoParams| attention(&b, ctx),
        )
        .reads(),
    );
    overseer_only(
        table,
        method(
            "overseer.status",
            "Whether this core's Overseer is on and willing to lead.",
            |ctx, _: NoParams| {
                Ok(Willing {
                    willing: ctx.kernel.read(willing)?,
                })
            },
        )
        .reads(),
    );
    overseer_only(
        table,
        method(
            "overseer.grants",
            "The grants in force.",
            |ctx, _: NoParams| grants(ctx),
        )
        .reads(),
    );
}

fn register_grants(table: &mut MethodTable) {
    table.add(method(
        "overseer.grant",
        "Let the Overseer take one kind of action without asking, for a while.",
        |ctx, p: GrantParams| grant(ctx, &p),
    ));
    table.add(method(
        "overseer.revoke",
        "Withdraw a grant: that action asks again.",
        |ctx, p: KindParams| {
            ctx.kernel.write(|w| {
                w.conn().execute(
                    "DELETE FROM overseer_grants WHERE kind = ?1",
                    [act::canonical(&p.kind)],
                )?;
                Ok(())
            })?;
            grants(ctx)
        },
    ));
    table.add(method(
        "overseer.willing",
        "Say whether this core's Overseer is on and may lead. A core that is not \
         willing is never named.",
        |ctx, p: WillingParams| set_willing(ctx, &p),
    ));
}

/// Start the Overseer's worker: every few seconds it looks after this
/// machine's sessions, settles the actions people have answered, flags
/// down what newly waits on the person, wakes the Overseer to tell them
/// when that is due, and posts the morning brief.
pub fn start(kernel: &Arc<kernel::Kernel>, board: Board, live: Arc<live::Live>) {
    if let Err(err) = crate::methods::automation::begin(kernel) {
        crate::server::log(&format!("automations: {}", err.message));
    }
    let kernel = Arc::downgrade(kernel);
    std::thread::spawn(move || {
        let mut awake = brief_when::Awake::default();
        loop {
            std::thread::sleep(TICK);
            let Some(kernel) = kernel.upgrade() else {
                return;
            };
            let _ = care_api::sweep(&kernel, &board);
            let _ = act_api::settle(&board, &kernel);
            let _ = request_api::settle(&kernel);
            let _ = flag_api::sweep(&kernel, &board);
            let _ = wake::tick(&kernel, &live);
            if let Err(err) = brief_api::tick(&kernel, &board, &mut awake) {
                crate::server::log(&format!("morning brief: {}", err.message));
            }
            let _ = recover::resume_due(&kernel, &live);
            let _ = usage::at_reset(&kernel, &live);
            let _ = crate::methods::followup::scan::sweep(&kernel);
            crate::methods::automation::tick(&kernel, &board, &live);
        }
    });
}

/// How often the worker looks.
const TICK: std::time::Duration = std::time::Duration::from_secs(2);

pub fn register(table: &mut MethodTable, board: &Board, live: &Arc<live::Live>) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<LeadEvent>(
        "lead.changed",
        "A project's lead core changed.",
        "Nothing to apply to tasks; `lead.core`'s Overseer now acts for everyone.",
    ));
    let b = board.clone();
    table.add(method(
        "overseer.lead",
        "Name the core whose Overseer acts for everyone on a project.\n\nFor one person's \
         machines the project's home names it; for a team, the server does. Pass the lead \
         now as `previous`, so two namings racing cannot both win.",
        move |ctx, p: LeadParams| name_lead(&b, ctx, p),
    ));
    register_reads(table, board);
    register_grants(table);
    talk_api::register(table, live);
    compact_api::register(table, live);
    history::register(table);
    delegate::register(table, live);
    chain::register(table);
    decide::register(table, live);
    cost::register(table);
    care_api::register(table, board);
    act_api::register(table, board);
    make_api::register(table, board);
    request_api::register(table, board);
    edit_api::register(table, board);
    move_act::register(table, board);
    clean_api::register(table, board);
    command_api::register(table, live);
    add_api::register(table, board);
    answer::register(table);
    policy_api::register(table, board);
    brief_api::register(table, board);
    table.add_migrations(flag_api::MIGRATIONS);
    table.add_migrations(route::MIGRATIONS);
    table.add_event(event::<flag_api::FlaggedEvent>(
        "overseer.flagged",
        "Something newly waits on this person: a gate or question, a run ready to merge or \
         failed, a teammate's departure. Sent once per item.",
        "Show `item.todo` to the person; `overseer.answer` takes `item.item`.",
    ));
    leads::register(table, board);
    projects::register(table, board);
    files::register(table);
    table.set_overseer_check(Box::new(role::check));
    live.terminals.observe(live.clone());
}
