//! `overseer.act`: the Overseer asks to take an action. Granted kinds are
//! taken at once; anything else asks its person through an
//! `overseer-action` gate, and the worker settles it once answered. A
//! denied action is not taken. Either way the Overseer is told, in its
//! conversation, on its next turn.

use kernel::Kernel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::act::{self, ActParams, Outcome};
use super::consent::{Consent, use_asked};
use super::grants::granted;
use super::live::say;
use super::{make, names, role, words};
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
    /// `queued` (waiting on its person), `done`, `denied` (not taken) or
    /// `failed` (approved, but refused: by the rules, say, when this core
    /// does not lead).
    pub state: String,
    /// The gate its person answers, when it asked.
    pub gate: Option<String>,
    /// What came of it.
    pub outcome: Option<String>,
    /// Whether it has happened: report it as done only when this is set.
    pub done: bool,
    /// Whether it waits on a person: report it as asked, never as done.
    pub queued: bool,
    /// Who allowed it: `operator` (its person called), `asked in line <n>`
    /// (the Overseer, on its person's words in that line), `grant`, or
    /// `gate` (its person approved it). None while it waits.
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

const COLUMNS: &str = "id, params, summary, gate, state, outcome, consent, made";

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
struct Settled<'a> {
    state: &'a str,
    outcome: &'a Outcome,
    consent: Option<Consent>,
}

/// Record where an action stands, tell its conversation, and say so.
fn record(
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
    record(kernel, id, &settled, tell)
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

/// The grant kinds an action needs to go ahead without asking.
fn needs(p: &ActParams) -> Vec<&str> {
    if make::is_make(&p.kind) {
        make::kinds(p)
    } else {
        vec![p.kind.as_str()]
    }
}

/// Whether the action goes ahead now, and on whose word: the operator
/// calling, every kind it needs granted, or its person's own words in the
/// running turn (`consent`). `None` asks through a gate, as a dispatch with
/// the Overseer's context always does.
fn consent_now(
    ctx: &Ctx<'_>,
    conversation: Option<&str>,
    p: &ActParams,
) -> Result<Option<Consent>, RpcError> {
    let Some(c) = conversation else {
        return Ok(Some(Consent::Operator));
    };
    if make::always_asks(p) {
        return Ok(None);
    }
    let all_granted = ctx.kernel.read(|conn| {
        needs(p)
            .iter()
            .try_fold(true, |ok, kind| Ok(ok && granted(conn, kind, c)?))
    })?;
    if all_granted {
        return Ok(Some(Consent::Granted));
    }
    Ok(ctx
        .kernel
        .write(|w| use_asked(w.conn(), c))?
        .map(Consent::Asked))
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
    // Pin the project now: the action stored, shown and later carried out
    // names it by id, so a rename between asking and approving changes
    // nothing.
    let project = ctx
        .kernel
        .read(|conn| crate::methods::project::resolve(conn, &asked.project))?;
    words::plain("project", &project.id).map_err(RpcError::invalid_params)?;
    // The core reads a milestone's tasks for the gate and binds the approval
    // to them as they stand; the Overseer cannot.
    let (counted, bound) = match asked.milestone.as_deref() {
        Some(m) if asked.kind == super::milestone_act::KIND => {
            let (c, b) = super::milestone_act::bind(ctx.kernel, &project.id, m)?;
            (Some(c), Some(b))
        }
        _ => (None, None),
    };
    let pinned = ActParams {
        project: project.id.clone(),
        counted,
        bound,
        ..asked.clone()
    };
    let p = &pinned;
    let conversation = match ctx.caller.session_row() {
        Some(_) if for_run.is_none() => Some(role::mine(ctx)?.id),
        _ => None,
    };
    let id = id.map_or_else(|| format!("a-{}", kernel::random_hex(4)), str::to_owned);
    let ids = [
        p.task.as_str(),
        p.run.as_deref().unwrap_or(""),
        p.milestone.as_deref().unwrap_or(""),
    ];
    // A watch's summary shows its command exactly as it will run.
    let summary = if let Some(said) = for_run {
        said.to_owned()
    } else if p.kind == "watch" {
        act::summary(p)
    } else {
        names::rename(
            &act::summary(p),
            &names::id_names(ctx.kernel, board, &project, &ids),
        )
    };
    let now = kernel::now_ms();
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO overseer_actions (id, conversation, params, summary, state, at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
            (&id, &conversation, serde_json::to_string(p).unwrap_or_default(), &summary, now),
        )?;
        Ok(())
    })?;
    let at_once = match for_run {
        Some(_) => None,
        None => consent_now(ctx, conversation.as_deref(), p)?,
    };
    if let Some(consent) = at_once {
        return take(board, ctx.kernel, &id, p, consent);
    }
    // The gate carries the whole action, so the person sees each part's
    // body and writes and the project it resolves to, not just the line.
    let sent = ctx.kernel.call(
        ctx.caller,
        "gate.ask",
        json!({ "type": "overseer-action", "body": summary,
                "data": { "conversation": conversation, "actionId": id, "summary": summary,
                          "project": { "id": project.id, "name": project.name, "path": project.path },
                          "action": p } }),
    )?;
    let gate = sent["message"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    ctx.kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_actions SET gate = ?2 WHERE id = ?1",
            (&id, &gate),
        )?;
        Ok(())
    })?;
    ctx.kernel.read(|c| {
        Ok(c.query_row(
            &format!("SELECT {COLUMNS} FROM overseer_actions WHERE id = ?1"),
            [&id],
            row,
        )?)
    })
}

/// Carry out or drop every queued action its person has answered.
pub fn settle(board: &Board, kernel: &Kernel) -> Result<(), RpcError> {
    for action in kernel.read(|c| list(c, true))? {
        let Some(gate) = &action.gate else { continue };
        let got = kernel.call(runner::operator(), "gate.get", json!({ "gate": gate }))?;
        let Some(answer) = got.get("answer").filter(|a| !a.is_null()) else {
            continue;
        };
        let (p, _) = kernel.read(|c| params_of(c, &action.id))?;
        if answer["choice"] == "approve" {
            take(board, kernel, &action.id, &p, Consent::Gate)?;
        } else {
            let said = answer["body"].as_str().unwrap_or("deny");
            let outcome =
                Outcome::said(format!("your person denied it ({said}); it was not taken"));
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
    }
    Ok(())
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(kernel::methods::event::<ActionEvent>(
        "overseer.action",
        "An action the Overseer asked for was taken, denied or refused.",
        "Replace the action you hold with `action`.",
    ));
    let b = board.clone();
    table.add(
        method(
            "overseer.act",
            "Ask to requeue, reassign or split a task, dispatch a run on it, or create a task \
             or plan.\n\nTaken at once when its person is the one asking, asked for it in \
             their own words this turn, or granted that kind; otherwise it waits on them \
             through a gate: `queued`, not done. Requeue, reassign and split act for everyone, \
             so the rules refuse them unless this core leads the project.",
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
        .access(Access::Overseer),
    );
}
