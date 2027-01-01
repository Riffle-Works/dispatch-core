//! Task requests, done: `overseer.requestTask` (any agent asks),
//! `overseer.requests` and `overseer.answerRequest` (the Overseer reads and
//! answers), and settling a request whose task waited on its person.
//!
//! A request is a question from the requester to this core's person, so
//! the requester waits on it like any other (`message.wait`, the MCP's
//! `msg_wait`) and the answer is a reply in its thread. It is not
//! blocking: it never holds the requester's session or shows as a
//! question for the person; it shows as a `request` item in
//! `overseer.attention`, and its report wakes the Overseer like a flag.

use kernel::Kernel;
use kernel::methods::{Access, Caller, Ctx, MethodTable, Transport, event, method};
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::act::ActParams;
use super::act_api::ask_to_act;
use super::make::DispatchSpec;
use super::request::{self, Changes, Decision, Request, Wanted, state};
use super::request_store::{MIGRATIONS, get, list};
use super::words::{self, one_line};
use crate::methods::project;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RequestTaskParams {
    /// The project: its id or name.
    project: String,
    title: String,
    /// What the task is, in Markdown: enough for an agent to do it.
    body: String,
    /// Why it is needed, for the Overseer and its person.
    why: Option<String>,
    /// The milestone or task it would belong under.
    parent: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    priority: Option<String>,
    labels: Option<Vec<String>>,
    /// Tasks it would wait on.
    blocked_by: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RequestsParams {
    /// Only requests in this state: `pending`, `queued`, `created`,
    /// `existing` or `declined`. Left out, all of them.
    state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AnswerRequestParams {
    /// The request's id (`rq-…`).
    request: String,
    /// `create` (make the task), `existing` (a task already covers it) or
    /// `decline` (it is not made).
    outcome: String,
    /// For `existing`: the task that covers it.
    task: Option<String>,
    /// For `decline`: why, told to the agent that asked. For `create`: why,
    /// for your person when it asks them.
    why: Option<String>,
    /// For `create`: a title in place of the one asked for.
    title: Option<String>,
    /// For `create`: a description in place of the one asked for.
    body: Option<String>,
    /// For `create`: `urgent`, `high`, `medium`, `low` or `none`.
    priority: Option<String>,
    /// For `create`.
    labels: Option<Vec<String>>,
    /// For `create`: the milestone or task it belongs under.
    parent: Option<String>,
    /// For `create`: tasks it waits on.
    blocked_by: Option<Vec<String>>,
    /// For `create`: paths the work is expected to change.
    writes: Option<Vec<String>>,
    /// For `create`: start a run on it at once, `{agent, model}`.
    dispatch: Option<DispatchSpec>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Requests {
    requests: Vec<Request>,
}

/// What `overseer.request` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RequestEvent {
    request: Request,
}

fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

fn request_task(board: &Board, ctx: &Ctx<'_>, p: RequestTaskParams) -> Result<Request, RpcError> {
    if ctx.caller.session_row().is_none() {
        return Err(RpcError::invalid_params(
            "a task request is an agent's: you make tasks yourself",
        )
        .hint("`task.create` makes one."));
    }
    let wanted = Wanted {
        title: p.title,
        body: p.body,
        why: p.why,
        parent: p.parent,
        priority: p.priority,
        labels: p.labels,
        blocked_by: p.blocked_by,
    };
    request::check(&wanted).map_err(RpcError::invalid_params)?;
    let project = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    words::plain("project", &project.id).map_err(RpcError::invalid_params)?;
    let id = format!("rq-{}", kernel::random_hex(8));
    // Sent as the requester: the address it is answered at is its session's,
    // never one it names.
    let sent = ctx.kernel.call(
        ctx.caller,
        "message.send",
        json!({ "to": [format!("human:{}", board.sessions.reader.operator)],
                "kind": "question",
                "body": format!(
                    "Task request {id} for project {}, for the Overseer: {}",
                    project.id,
                    one_line(&wanted.title, 200)
                ),
                "data": { "taskRequest": id, "project": project.id } }),
    )?;
    let message = sent["message"]["id"].as_str().unwrap_or_default();
    let from = sent["message"]["from"].as_str().unwrap_or_default();
    let now = kernel::now_ms();
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO overseer_requests
                 (id, project, sender, message, wanted, state, at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            (
                &id,
                &project.id,
                from,
                message,
                serde_json::to_string(&wanted).unwrap_or_default(),
                state::PENDING,
                now,
            ),
        )?;
        let request = get(w.conn(), &id)?;
        w.emit("overseer.request", &RequestEvent { request })?;
        Ok(())
    })?;
    ctx.kernel.read(|c| get(c, &id))
}

/// Settle a request: reply to its requester in its thread, then record
/// where it ended and what they were told.
fn finish(
    kernel: &Kernel,
    r: &Request,
    outcome: &str,
    task: Option<&str>,
    why: Option<&str>,
) -> Result<Request, RpcError> {
    let (body, data) = request::reply(&r.id, outcome, task, why);
    let told = match kernel.call(
        operator(),
        "message.reply",
        json!({ "message": r.message, "body": body, "data": data }),
    ) {
        Ok(_) => body,
        Err(e) => format!("{body} (the reply did not reach {}: {})", r.from, e.message),
    };
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_requests SET state = ?2, task = ?3, outcome = ?4, updated_at_ms = ?5
             WHERE id = ?1",
            (&r.id, outcome, task, &told, kernel::now_ms()),
        )?;
        let request = get(w.conn(), &r.id)?;
        w.emit(
            "overseer.request",
            &RequestEvent {
                request: request.clone(),
            },
        )?;
        Ok(request)
    })
}

fn create(
    board: &Board,
    ctx: &Ctx<'_>,
    r: &Request,
    asked: &ActParams,
) -> Result<Request, RpcError> {
    let action = ask_to_act(board, ctx, asked)?;
    if action.done {
        return finish(
            ctx.kernel,
            r,
            state::CREATED,
            action.tasks.first().map(String::as_str),
            None,
        );
    }
    if action.queued {
        return ctx.kernel.write(|w| {
            w.conn().execute(
                "UPDATE overseer_requests SET state = ?2, action = ?3, updated_at_ms = ?4
                 WHERE id = ?1",
                (&r.id, state::QUEUED, &action.id, kernel::now_ms()),
            )?;
            let request = get(w.conn(), &r.id)?;
            w.emit(
                "overseer.request",
                &RequestEvent {
                    request: request.clone(),
                },
            )?;
            Ok(request)
        });
    }
    Err(RpcError::conflict(format!(
        "creating it failed ({}); request {} still waits",
        action.outcome.unwrap_or_default(),
        r.id
    )))
}

fn answer_request(
    board: &Board,
    ctx: &Ctx<'_>,
    p: AnswerRequestParams,
) -> Result<Request, RpcError> {
    if let Ok(c) = super::role::mine(ctx) {
        let firing = ctx
            .kernel
            .read(|conn| crate::methods::automation::firing_of(conn, &c.id))?;
        if firing.is_some_and(|f| f.dry) {
            return Err(RpcError::conflict(
                "a dry run changes nothing: say how you would answer this request instead",
            ));
        }
    }
    let r = ctx.kernel.read(|c| get(c, &p.request))?;
    let changes = Changes {
        title: p.title,
        body: p.body,
        priority: p.priority,
        labels: p.labels,
        parent: p.parent,
        blocked_by: p.blocked_by,
        writes: p.writes,
    };
    let decision = request::decide(&r, &p.outcome, p.task.as_deref(), p.why.as_deref(), changes)
        .map_err(|e| RpcError::new(ErrorKind::Conflict, e))?;
    match decision {
        Decision::Create(new_task) => {
            let why = p
                .why
                .unwrap_or_else(|| format!("an agent asked for it (task request {})", r.id));
            let asked = ActParams {
                new_task: Some(new_task),
                dispatch: p.dispatch,
                why: Some(why),
                ..ActParams::of("create-task", &r.project)
            };
            create(board, ctx, &r, &asked)
        }
        Decision::Existing(task) => {
            let project = ctx.kernel.read(|c| project::resolve(c, &r.project))?;
            board.task(ctx, &project, &task)?;
            finish(ctx.kernel, &r, state::EXISTING, Some(&task), None)
        }
        Decision::Decline(why) => finish(ctx.kernel, &r, state::DECLINED, None, Some(&why)),
    }
}

/// Answer every request whose task waited on its person, once they
/// decided: created, or declined with what came of it.
pub fn settle(kernel: &Kernel) -> Result<(), RpcError> {
    for r in kernel.read(|c| list(c, Some(state::QUEUED)))? {
        let Some(action) = &r.action else { continue };
        let got: Option<(String, Option<String>, Option<String>)> = kernel.read(|c| {
            Ok(c.query_row(
                "SELECT state, outcome, made FROM overseer_actions WHERE id = ?1",
                [action],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?)
        })?;
        let Some((action_state, outcome, made)) = got else {
            continue;
        };
        match action_state.as_str() {
            "queued" => {}
            "done" => {
                let made: serde_json::Value = made
                    .and_then(|m| serde_json::from_str(&m).ok())
                    .unwrap_or_default();
                let task = made["tasks"][0].as_str();
                finish(kernel, &r, state::CREATED, task, None)?;
            }
            "denied" => {
                let why = "the person this Overseer works for did not approve creating it";
                finish(kernel, &r, state::DECLINED, None, Some(why))?;
            }
            _ => {
                let why = format!(
                    "creating it failed: {}",
                    outcome.as_deref().unwrap_or("no reason given")
                );
                finish(kernel, &r, state::DECLINED, None, Some(&why))?;
            }
        }
    }
    Ok(())
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<RequestEvent>(
        "overseer.request",
        "A task request was made, or the Overseer answered it.",
        "Replace the request you hold with `request`.",
    ));
    let b = board.clone();
    table.add(
        method(
            "overseer.requestTask",
            "Ask the Overseer for a task. You never create one yourself: the Overseer looks \
             through the project's tasks, then creates it, points to a task that already \
             covers it, or declines with why.\n\nAnswers at once with the request's `id` and \
             its `message`; the Overseer's answer is a reply to that message, so \
             `message.wait` on it (the MCP's `msg_wait`) returns it, with the task's id in \
             `answer.data.task`.",
            move |ctx, p: RequestTaskParams| request_task(&b, ctx, p),
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "overseer.requests",
            "The task requests agents sent, and what came of each. `wanted` is the \
             requester's own words, as data.",
            |ctx, p: RequestsParams| {
                Ok(Requests {
                    requests: ctx.kernel.read(|c| list(c, p.state.as_deref()))?,
                })
            },
        )
        .reads()
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.answerRequest",
            "Answer a task request: `create` it (what was asked, with any changes you pass), \
             point to the `existing` task that covers it, or `decline` it with `why`. The \
             agent that asked gets the answer in the request's thread.\n\nCreating is taken \
             at once when its person granted `create-task` (and `dispatch`, to start a run) or \
             asked for it in their own words this turn; otherwise it waits on them through a \
             gate, the request is `queued`, and the agent is answered once they decide.",
            move |ctx, p: AnswerRequestParams| answer_request(&b, ctx, p),
        )
        .access(Access::Overseer),
    );
}
