//! `overseer.act`: the Overseer asks to take an action. What the policy
//! lets it decide, and granted kinds, are taken at once; anything else asks
//! its person through an `overseer-action` gate (a proposal when the policy
//! says `propose`), and the worker settles it once answered. A denied
//! action is not taken. Either way the Overseer is told, in its
//! conversation, on its next turn. A decision leaves a record: a line in
//! the conversation and a comment on the task it touched.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use kernel::Kernel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::act::{self, ActParams, Outcome};
use super::act_consent::{consent_now, plan_only};
use super::consent::Consent;
use super::live::say;
use super::policy::Mode;
use super::start_ask::{self, Once};
use super::{act_gate, names, policy_act, policy_bind, role, start_once, waits, words};
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "overseer/0006-actions",
        sql: "CREATE TABLE overseer_actions (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              conversation TEXT,
              params TEXT NOT NULL,
              summary TEXT NOT NULL,
              gate TEXT,
              state TEXT NOT NULL,
              outcome TEXT,
              at_ms INTEGER NOT NULL,
              updated_at_ms INTEGER NOT NULL
          );",
    },
    Migration {
        id: "overseer/0008-action-consent",
        sql: "ALTER TABLE overseer_actions ADD COLUMN consent TEXT;
              ALTER TABLE overseer_actions ADD COLUMN made TEXT;",
    },
    Migration {
        id: "overseer/0018-action-reason",
        sql: "ALTER TABLE overseer_actions ADD COLUMN reason TEXT;",
    },
];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// An action the Overseer asked for, and what came of it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub id: String,
    pub kind: String,
    pub summary: String,
    /// `queued` (waiting on its person), `done`, `denied` (not taken),
    /// `failed` (approved, but refused: by the rules, say, when this core
    /// does not lead), `closed` (a start the core closed, unanswered or
    /// not: its task got a run or is finished, or a newer request replaced
    /// it; `outcome` says which) or `planned` (asked in an automation's dry
    /// run: never taken).
    pub state: String,
    /// The gate its person answers, when it asked.
    pub gate: Option<String>,
    /// Why it asked its person rather than going ahead, in plain words.
    /// None when it never asked.
    pub reason: Option<String>,
    /// What came of it.
    pub outcome: Option<String>,
    /// Whether it has happened: report it as done only when this is set.
    pub done: bool,
    /// Whether it waits on a person: report it as asked, never as done.
    pub queued: bool,
    /// Who allowed it: `operator` (its person called), `asked in line <n>`
    /// (the Overseer, on its person's words in that line), `grant`,
    /// `decided` (the policy let the Overseer decide it), or `gate` (its
    /// person approved it). None while it waits.
    pub consent: Option<String>,
    /// The tasks it made, a plan's milestone first.
    pub tasks: Vec<String>,
    /// The runs it started.
    pub runs: Vec<String>,
}

/// What an action made, as stored.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Made {
    tasks: Vec<String>,
    runs: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Actions {
    actions: Vec<Action>,
}

/// What `overseer.action` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ActionEvent {
    action: Action,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Action> {
    let state: String = r.get(4)?;
    let params: String = r.get(1)?;
    let kind = serde_json::from_str::<ActParams>(&params)
        .map(|p| p.kind)
        .unwrap_or_default();
    let made: Made = r
        .get::<_, Option<String>>(7)?
        .and_then(|m| serde_json::from_str(&m).ok())
        .unwrap_or_default();
    Ok(Action {
        consent: r.get(6)?,
        reason: r.get(8)?,
        tasks: made.tasks,
        runs: made.runs,
        id: r.get(0)?,
        kind,
        summary: r.get(2)?,
        gate: r.get(3)?,
        outcome: r.get(5)?,
        done: state == "done",
        queued: state == "queued",
        state,
    })
}

const COLUMNS: &str = "id, params, summary, gate, state, outcome, consent, made, reason";

fn list(conn: &Connection, only_queued: bool) -> Result<Vec<Action>, RpcError> {
    let filter = if only_queued {
        "WHERE state = 'queued'"
    } else {
        ""
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM overseer_actions {filter} ORDER BY n"
    ))?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What an action of a conversation made, in its project.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct MadeIn {
    pub project: String,
    pub tasks: Vec<String>,
    pub runs: Vec<String>,
}

/// What a conversation's actions came to.
#[derive(Debug)]
pub(super) struct Acts {
    /// What those taken made, oldest first.
    pub made: Vec<MadeIn>,
    /// Those waiting on the person.
    pub queued: Vec<Action>,
}

/// What `conversation`'s actions made, and those still waiting.
pub(super) fn made_in(conn: &Connection, conversation: &str) -> Result<Acts, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM overseer_actions WHERE conversation = ?1 ORDER BY n"
    ))?;
    let all: Vec<(Action, String)> = stmt
        .query_map([conversation], |r| Ok((row(r)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut acts = Acts {
        made: Vec::new(),
        queued: Vec::new(),
    };
    for (action, params) in all {
        if action.queued {
            acts.queued.push(action);
        } else if !(action.tasks.is_empty() && action.runs.is_empty()) {
            let project = serde_json::from_str::<ActParams>(&params).map(|p| p.project);
            acts.made.push(MadeIn {
                project: project.unwrap_or_default(),
                tasks: action.tasks,
                runs: action.runs,
            });
        }
    }
    Ok(acts)
}

fn params_of(conn: &Connection, id: &str) -> Result<(ActParams, Option<String>), RpcError> {
    let (raw, conversation): (String, Option<String>) = conn.query_row(
        "SELECT params, conversation FROM overseer_actions WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let p = serde_json::from_str(&raw)
        .map_err(|e| RpcError::internal(format!("a stored action: {e}")))?;
    Ok((p, conversation))
}

/// Where an action ends up: its state, what came of it, who allowed it.
pub(super) struct Settled<'a> {
    pub state: &'a str,
    pub outcome: &'a Outcome,
    pub consent: Option<Consent>,
}

/// Record where an action stands, tell its conversation, and say so.
pub(super) fn record(
    kernel: &Kernel,
    id: &str,
    settled: &Settled<'_>,
    tell: Option<&str>,
) -> Result<Action, RpcError> {
    let made = serde_json::to_string(&Made {
        tasks: settled.outcome.tasks.clone(),
        runs: settled.outcome.runs.clone(),
    })
    .unwrap_or_default();
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_actions SET state = ?2, outcome = ?3, updated_at_ms = ?4,
             consent = ?5, made = ?6 WHERE id = ?1",
            (
                id,
                settled.state,
                &settled.outcome.text,
                kernel::now_ms(),
                settled.consent.map(Consent::word),
                &made,
            ),
        )?;
        let action = w.conn().query_row(
            &format!("SELECT {COLUMNS} FROM overseer_actions WHERE id = ?1"),
            [id],
            row,
        )?;
        let (_, conversation) = params_of(w.conn(), id)?;
        if let (Some(c), Some(text)) = (conversation, tell) {
            say(w, &c, None, "notice", text, false)?;
        }
        w.emit(
            "overseer.action",
            &ActionEvent {
                action: action.clone(),
            },
        )?;
        Ok(action)
    })
}

/// Take the action now and record what came of it.
fn take(
    board: &Board,
    kernel: &Kernel,
    id: &str,
    p: &ActParams,
    consent: Consent,
) -> Result<Action, RpcError> {
    let word = consent.word();
    let taken = super::speak::Taken {
        action: id,
        consent: &word,
    };
    let (state, outcome) = match super::doer::carry_out(board, kernel, p, &taken) {
        Ok(done) => ("done", done),
        Err(err) => (
            "failed",
            Outcome::said(
                format!("refused: {} {}", err.message, err.hint)
                    .trim()
                    .to_owned(),
            ),
        ),
    };
    let outcome = Outcome {
        text: by_name(board, kernel, p, &outcome),
        ..outcome
    };
    let text = format!("The {} you asked for is {state}: {}.", p.kind, outcome.text);
    // A gate answered later is news to the Overseer; anything taken at once
    // is in the answer it already has.
    let tell = (consent == Consent::Gate).then_some(text.as_str());
    let settled = Settled {
        state,
        outcome: &outcome,
        consent: Some(consent),
    };
    let action = record(kernel, id, &settled, tell)?;
    if consent == Consent::Decided && state == "done" {
        decided(kernel, id, p, &action)?;
    }
    Ok(action)
}

/// Leave a decision's record: a line in the deciding conversation and a
/// comment on the task or milestone it touched.
fn decided(kernel: &Kernel, id: &str, p: &ActParams, action: &Action) -> Result<(), RpcError> {
    let made = Outcome {
        text: String::new(),
        tasks: action.tasks.clone(),
        runs: action.runs.clone(),
    };
    let what = policy_act::record_text(&super::act::summary_what(p), p.why.as_deref());
    let failed = policy_act::touched(kernel, p, &made)
        .and_then(|task| policy_act::comment(kernel, &p.project, &task, &what));
    let line = match failed {
        Some(why) => format!("{what} (its comment on the task failed: {why})"),
        None => what,
    };
    let (_, conversation) = kernel.read(|c| params_of(c, id))?;
    if let Some(c) = conversation {
        kernel.write(|w| say(w, &c, None, "decision", &line, true))?;
    }
    Ok(())
}

/// What came of an action, its ids replaced by what people call them.
fn by_name(board: &Board, kernel: &Kernel, p: &ActParams, outcome: &Outcome) -> String {
    let Ok(project) = kernel.read(|c| crate::methods::project::resolve(c, &p.project)) else {
        return outcome.text.clone();
    };
    let mut ids: Vec<&str> = vec![
        p.task.as_str(),
        p.run.as_deref().unwrap_or(""),
        p.milestone.as_deref().unwrap_or(""),
    ];
    ids.extend(outcome.tasks.iter().map(String::as_str));
    ids.extend(outcome.runs.iter().map(String::as_str));
    names::rename(
        &outcome.text,
        &names::id_names(kernel, board, &project, &ids),
    )
}

pub fn ask_to_act(board: &Board, ctx: &Ctx<'_>, asked: &ActParams) -> Result<Action, RpcError> {
    if act::canonical(&asked.kind) == "watch" {
        return Err(RpcError::invalid_params(
            "a watch is started with `watch_start`, which shows its person the whole command",
        ));
    }
    ask(board, ctx, asked, None, None)
}

/// Ask for the watch `watch.start` made, as action `id`, which it already
/// recorded on the watch: only that action may turn it on.
pub fn ask_watch(
    board: &Board,
    ctx: &Ctx<'_>,
    asked: &ActParams,
    id: &str,
) -> Result<Action, RpcError> {
    ask(board, ctx, asked, Some(id), None)
}

/// Ask the person for a run's watch, as action `id`: always through a gate
/// worded `summary`, whatever the run's mode or grants, and settled like
/// the Overseer's own actions.
pub fn ask_run_watch(
    board: &Board,
    ctx: &Ctx<'_>,
    asked: &ActParams,
    id: &str,
    summary: &str,
) -> Result<Action, RpcError> {
    ask(board, ctx, asked, Some(id), Some(summary))
}

/// Pin the project now: the action stored, shown and later carried out
/// names it by id, so a rename between asking and approving changes
/// nothing. A change to the policy everywhere names none, nor does adding a
/// project.
fn pin_project(
    ctx: &Ctx<'_>,
    asked: &ActParams,
) -> Result<Option<crate::methods::project::Project>, RpcError> {
    let none = [super::policy_api::SET_POLICY, super::add_api::KIND];
    if asked.project.is_empty() && none.contains(&asked.kind.as_str()) {
        return Ok(None);
    }
    let found = ctx
        .kernel
        .read(|conn| crate::methods::project::resolve(conn, &asked.project))?;
    words::plain("project", &found.id).map_err(RpcError::invalid_params)?;
    Ok(Some(found))
}

/// What the action does, for its gate: for a run's watch, `for_run`.
fn summarize(
    board: &Board,
    ctx: &Ctx<'_>,
    project: Option<&crate::methods::project::Project>,
    p: &ActParams,
    for_run: Option<&str>,
) -> String {
    let ids = [
        p.task.as_str(),
        p.run.as_deref().unwrap_or(""),
        p.milestone.as_deref().unwrap_or(""),
    ];
    // A watch's summary shows its command exactly as it will run.
    if let Some(said) = for_run {
        said.to_owned()
    } else if let (false, Some(project)) = (p.kind == "watch", project) {
        names::rename(
            &act::summary(p),
            &names::id_names(ctx.kernel, board, project, &ids),
        )
    } else {
        act::summary(p)
    }
}

/// A task or milestone named by its key (`APP-4`) is pinned by its id too,
/// so every action finds it and one start is not taken for two.
fn by_id(
    board: &Board,
    ctx: &Ctx<'_>,
    project: Option<&crate::methods::project::Project>,
    asked: &ActParams,
) -> Result<ActParams, RpcError> {
    let id = |text: &str| match project {
        Some(p) if !text.is_empty() => board.resolve(ctx, p, text),
        _ => Ok(text.to_owned()),
    };
    Ok(ActParams {
        task: id(&asked.task)?,
        milestone: asked.milestone.as_deref().map(id).transpose()?,
        ..asked.clone()
    })
}

/// Keep why action `id` waits on its person.
fn because(kernel: &Kernel, id: &str, reason: &str) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_actions SET reason = ?2 WHERE id = ?1",
            (id, reason),
        )?;
        Ok(())
    })
}

fn ask(
    board: &Board,
    ctx: &Ctx<'_>,
    asked: &ActParams,
    id: Option<&str>,
    for_run: Option<&str>,
) -> Result<Action, RpcError> {
    let asked = &ActParams {
        kind: act::canonical(&asked.kind).to_owned(),
        ..asked.clone()
    };
    act::check(asked).map_err(RpcError::invalid_params)?;
    let project = pin_project(ctx, asked)?;
    let project_id = project.as_ref().map(|p| p.id.clone()).unwrap_or_default();
    let asked = &by_id(board, ctx, project.as_ref(), asked)?;
    // The core reads a milestone's tasks for the gate and binds the approval
    // to them as they stand; the Overseer cannot.
    let (counted, bound) = match asked.milestone.as_deref() {
        Some(m) if asked.kind == super::milestone_act::KIND => {
            let (c, b) = super::milestone_act::bind(ctx.kernel, &project_id, m)?;
            (Some(c), Some(b))
        }
        _ => (None, None),
    };
    let pinned = policy_act::pin(
        ctx.kernel,
        ActParams {
            project: project_id.clone(),
            counted,
            bound,
            ..asked.clone()
        },
    )?;
    let p = &pinned;
    let conversation = match ctx.caller.session_row() {
        Some(_) if for_run.is_none() => Some(role::mine(ctx)?.id),
        _ => None,
    };
    let id = id.map_or_else(|| format!("a-{}", kernel::random_hex(4)), str::to_owned);
    let summary = summarize(board, ctx, project.as_ref(), p, for_run);
    let now = kernel::now_ms();
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO overseer_actions (id, conversation, params, summary, state, at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
            (&id, &conversation, serde_json::to_string(p).unwrap_or_default(), &summary, now),
        )?;
        Ok(())
    })?;
    if let Some(c) = &conversation
        && let Some(planned) = plan_only(ctx.kernel, &id, c)?
    {
        return Ok(planned);
    }
    let consent = match for_run {
        Some(_) => Consent::Gate,
        None => consent_now(ctx, board, project.as_ref(), conversation.as_deref(), p)?,
    };
    if !consent.waits() {
        return take(board, ctx.kernel, &id, p, consent);
    }
    // A change to the policy is a proposal, though only a gate takes it.
    let mode = if consent == Consent::Proposed || p.kind == super::policy_api::SET_POLICY {
        Mode::Propose
    } else {
        Mode::Ask
    };
    let mut reason = waits::why(ctx, conversation.as_deref(), p)?;
    // Held until the gate is raised, so the next start sees this one.
    let _asking = (p.kind == start_once::KIND).then(start_once::asking);
    if p.kind == start_once::KIND {
        match start_ask::once(board, ctx.kernel, &id, conversation.as_deref(), p, reason)? {
            Once::Ask(why) => reason = why,
            Once::Instead(action) => return Ok(*action),
        }
    }
    because(ctx.kernel, &id, &reason)?;
    let raised = act_gate::raise(
        ctx.kernel,
        &act_gate::Raise {
            caller: ctx.caller,
            id: &id,
            conversation: conversation.as_deref(),
            summary: &summary,
            project: project
                .as_ref()
                .map(|p| json!({ "id": p.id, "name": p.name, "path": p.path })),
            mode,
            p,
        },
    );
    if let Err(err) = raised {
        // Nobody can answer it: said so, rather than left waiting.
        let outcome = Outcome::said(format!("it could not be asked: {}", err.message));
        let settled = Settled {
            state: "failed",
            outcome: &outcome,
            consent: None,
        };
        record(ctx.kernel, &id, &settled, None)?;
        return Err(err);
    }
    get(ctx.kernel, &id)
}

pub(super) fn get(kernel: &Kernel, id: &str) -> Result<Action, RpcError> {
    kernel.read(|c| {
        Ok(c.query_row(
            &format!("SELECT {COLUMNS} FROM overseer_actions WHERE id = ?1"),
            [id],
            row,
        )?)
    })
}

/// Carry out or drop every queued action its person has answered, and close
/// the starts no longer needed. One that cannot be settled holds up no other.
pub fn settle(board: &Board, kernel: &Kernel) -> Result<(), RpcError> {
    for action in kernel.read(|c| list(c, true))? {
        if let Err(err) = settle_one(board, kernel, &action) {
            say_once(format!("overseer: settle {}: {}", action.id, err.message));
        }
    }
    start_once::drop_repeats(board, kernel)
}

/// Log what went wrong, once: the worker meets it again every round.
fn say_once(problem: String) {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if !said.contains(&problem) {
        crate::server::log(&problem);
        said.insert(problem);
    }
}

fn settle_one(board: &Board, kernel: &Kernel, action: &Action) -> Result<(), RpcError> {
    let Some(gate) = &action.gate else {
        return Ok(());
    };
    let got = kernel.call(runner::operator(), "gate.get", json!({ "gate": gate }))?;
    let (p, _) = kernel.read(|c| params_of(c, &action.id))?;
    if start_once::settled(board, kernel, &action.id, &p, &got["answer"])? {
        return Ok(());
    }
    let Some(answer) = got.get("answer").filter(|a| !a.is_null()) else {
        return Ok(());
    };
    // A yes covers only what it was shown: moved since, it lapses and
    // asks again. A target that cannot be read any more has moved.
    if answer["choice"] == "approve" && policy_bind::lapsed(kernel, &p).unwrap_or(true) {
        let text = match act_gate::again(kernel, &action.id, &got["gate"], &p) {
            Ok(new) => format!(
                "it changed since your person said yes (its head or checks moved); \
                 asked again as action {new}"
            ),
            Err(e) => format!(
                "it changed since your person said yes, and was not asked again: {}",
                e.message
            ),
        };
        let outcome = Outcome::said(text.clone());
        let settled = Settled {
            state: "failed",
            outcome: &outcome,
            consent: None,
        };
        let tell = format!("The {} you asked for was not taken: {text}.", p.kind);
        record(kernel, &action.id, &settled, Some(&tell))?;
    } else if answer["choice"] == "approve" {
        take(board, kernel, &action.id, &p, Consent::Gate)?;
    } else {
        let said = answer["body"].as_str().unwrap_or("deny");
        let outcome = Outcome::said(format!("your person denied it ({said}); it was not taken"));
        let text = format!(
            "The {} you asked for was denied: {said}. It was not taken.",
            p.kind
        );
        let settled = Settled {
            state: "denied",
            outcome: &outcome,
            consent: None,
        };
        record(kernel, &action.id, &settled, Some(&text))?;
    }
    Ok(())
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(kernel::methods::event::<ActionEvent>(
        "overseer.action",
        "An action the Overseer asked for was taken, denied, refused or closed.",
        "Replace the action you hold with `action`.",
    ));
    let b = board.clone();
    table.add(
        method(
            "overseer.act",
            "Ask to requeue, reassign or split a task, dispatch a run on it, or create a task \
             or plan.\n\nTaken at once when its person is the one asking, asked for it in \
             their own words this turn, or granted that kind; otherwise it waits on them \
             through a gate: `queued`, not done, with `reason` saying why. A dispatch with \
             `context` or `on`, and any kind their policy says to ask about, always waits: \
             without `context`, their words this turn are enough, for at most 10 actions on \
             one message. Asking again is no help: \
             the same dispatch is the one already waiting, and a changed one replaces it. \
             Requeue, reassign and split act for everyone, so the rules refuse them unless \
             this core leads the project.",
            move |ctx, p: ActParams| ask_to_act(&b, ctx, &p),
        )
        .access(Access::Overseer),
    );
    table.add(
        method(
            "overseer.actions",
            "The actions the Overseer asked for, and what came of each.",
            |ctx, _: NoParams| {
                Ok(Actions {
                    actions: ctx.kernel.read(|c| list(c, false))?,
                })
            },
        )
        .reads()
        .access(Access::Overseer),
    );
}
