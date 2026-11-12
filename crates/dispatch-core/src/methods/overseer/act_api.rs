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

use super::act::{self, ActParams};
use super::grants::granted;
use super::live::say;
use super::role;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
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
}];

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
    Ok(Action {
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

const COLUMNS: &str = "id, params, summary, gate, state, outcome";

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

/// Record where an action stands, tell its conversation, and say so.
fn record(
    kernel: &Kernel,
    id: &str,
    state: &str,
    outcome: &str,
    tell: Option<&str>,
) -> Result<Action, RpcError> {
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_actions SET state = ?2, outcome = ?3, updated_at_ms = ?4 WHERE id = ?1",
            (id, state, outcome, kernel::now_ms()),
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
    tell: bool,
) -> Result<Action, RpcError> {
    let (state, outcome) = match act::carry_out(board, kernel, p) {
        Ok(done) => ("done", done),
        Err(err) => (
            "failed",
            format!("refused: {} {}", err.message, err.hint)
                .trim()
                .to_owned(),
        ),
    };
    let text = format!("Action {id} ({}) is {state}: {outcome}.", p.kind);
    record(kernel, id, state, &outcome, tell.then_some(text.as_str()))
}

fn ask_to_act(board: &Board, ctx: &Ctx<'_>, asked: &ActParams) -> Result<Action, RpcError> {
    act::check(asked).map_err(RpcError::invalid_params)?;
    // Pin the project now: the action stored, shown and later carried out
    // names it by id, so a rename between asking and approving changes
    // nothing.
    let project = ctx
        .kernel
        .read(|conn| crate::methods::project::resolve(conn, &asked.project))?;
    act::plain("project", &project.id).map_err(RpcError::invalid_params)?;
    let pinned = ActParams {
        project: project.id.clone(),
        ..asked.clone()
    };
    let p = &pinned;
    let conversation = match ctx.caller.session_row() {
        Some(_) => Some(role::mine(ctx)?.id),
        None => None,
    };
    let id = format!("a-{}", kernel::random_hex(4));
    let summary = act::summary(p);
    let now = kernel::now_ms();
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO overseer_actions (id, conversation, params, summary, state, at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
            (&id, &conversation, serde_json::to_string(p).unwrap_or_default(), &summary, now),
        )?;
        Ok(())
    })?;
    // The operator asking is a person deciding; a grant is one decided
    // ahead of time.
    let granted_here = match &conversation {
        None => true,
        Some(c) => ctx.kernel.read(|conn| granted(conn, &p.kind, c))?,
    };
    if granted_here {
        return take(board, ctx.kernel, &id, p, false);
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
            take(board, kernel, &action.id, &p, true)?;
        } else {
            let said = answer["body"].as_str().unwrap_or("deny");
            let outcome = format!("your person denied it ({said}); it was not taken");
            let text = format!(
                "Action {} ({}) was denied: {said}. It was not taken.",
                action.id, p.kind
            );
            record(kernel, &action.id, "denied", &outcome, Some(&text))?;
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
            "Ask to requeue, reassign or split a task, or start a run on it.\n\nTaken at once \
             when its person granted that kind (or is the one asking); otherwise it waits on \
             them through a gate: `queued`, not done. Requeue, reassign and split act for \
             everyone, so the rules refuse them unless this core leads the project.",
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
