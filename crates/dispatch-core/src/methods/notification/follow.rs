//! `task.subscribe`, `task.unsubscribe`, `task.subscribers` (E1) and
//! `task.remind` (E4): what a task's `subscribers` and `reminders` fields
//! hold. Each change reads the field, decides the next value with
//! `notify`, and writes it against the rev it read, so two people changing
//! it at once both land.

use std::collections::BTreeMap;

use home::Command;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use notify::inbox::{Reminder, reminders};
use notify::subscribers::{choose, chosen, subscribers};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::methods::caller::me_actor;
use crate::methods::project::Project;
use crate::methods::task::board::{Board, applied, cid_or_new, refused};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FollowParams {
    project: String,
    /// The task.
    id: String,
    /// Who: a handle, `@handle` or actor. Defaults to you; a session names
    /// the person.
    who: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TaskParams {
    project: String,
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemindParams {
    project: String,
    /// The task.
    id: String,
    /// When, in ms since the epoch.
    at_ms: i64,
    /// What to remind you of.
    note: Option<String>,
    /// Whose reminder: a handle, `@handle` or actor. Defaults to you.
    who: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Followers {
    project: String,
    task: String,
    /// Everyone following, by key: who made it, is assigned, commented,
    /// was mentioned or chose to follow, less who chose to stop.
    subscribers: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Reminded {
    project: String,
    task: String,
    reminders: Vec<Reminder>,
}

/// How often a change is retried when someone else changed the field in
/// between.
const TRIES: usize = 3;

/// Change one field of a task from what it holds now. `next` gets the
/// board and answers the field's next value.
fn change(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    task: &str,
    field: &str,
    next: impl Fn(&home::Board) -> Result<Value, RpcError>,
) -> Result<(), RpcError> {
    for _ in 0..TRIES {
        let (value, rev) = ctx.kernel.read(|conn| {
            board.read(conn, project, |state, _| {
                let t = state.live(task).ok_or_else(|| {
                    refused(home::Refusal::UnknownTask {
                        id: task.to_owned(),
                    })
                })?;
                let rev = t.fields.get(field).map_or(0, |f| f.rev);
                Ok((next(state)?, rev))
            })
        })?;
        let command = Command::Set {
            id: task.to_owned(),
            fields: [(field.to_owned(), value)].into_iter().collect(),
            base: BTreeMap::from([(field.to_owned(), rev)]),
        };
        match board.submit(ctx, project, &cid_or_new(None), &command)? {
            // One field: stale is refused whole, and read again.
            home::Ack::Refused(home::Refusal::Stale { .. }) => {}
            ack => {
                applied(ack)?;
                return Ok(());
            }
        }
    }
    Err(RpcError::new(
        ErrorKind::Conflict,
        format!("`{field}` of `{task}` kept changing underneath; nothing was written"),
    )
    .hint("Try again."))
}

/// The person named, or the caller.
fn who_or_me(ctx: &Ctx<'_>, who: Option<&str>) -> Result<String, RpcError> {
    match who {
        Some(who) => Ok(who.to_owned()),
        None => me_actor(ctx),
    }
}

/// `who`'s key on this board.
fn key_of(state: &home::Board, who: &str) -> Result<String, RpcError> {
    notify::key(state, who).ok_or_else(|| RpcError::invalid_params(format!("`{who}` names nobody")))
}

fn follow(board: &Board, ctx: &Ctx<'_>, p: &FollowParams, on: bool) -> Result<Followers, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let who = who_or_me(ctx, p.who.as_deref())?;
    change(board, ctx, &project, &p.id, "subscribers", |state| {
        let key = key_of(state, &who)?;
        Ok(Value::from(choose(&chosen(state, &p.id), &key, on)))
    })?;
    list(board, ctx, &p.project, &p.id)
}

fn list(board: &Board, ctx: &Ctx<'_>, project: &str, task: &str) -> Result<Followers, RpcError> {
    let project = Board::project_to_read(ctx, project)?;
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            if state.live(task).is_none() {
                return Err(refused(home::Refusal::UnknownTask {
                    id: task.to_owned(),
                }));
            }
            Ok(Followers {
                project: project.id.clone(),
                task: task.to_owned(),
                subscribers: subscribers(state, task),
            })
        })
    })
}

fn remind(board: &Board, ctx: &Ctx<'_>, p: &RemindParams) -> Result<Reminded, RpcError> {
    if p.at_ms < 0 {
        return Err(RpcError::invalid_params(
            "`atMs` is a time since the epoch, not before it",
        ));
    }
    let project = Board::project(ctx, &p.project)?;
    let who = who_or_me(ctx, p.who.as_deref())?;
    change(board, ctx, &project, &p.id, "reminders", |state| {
        let mut all = reminders(state, &p.id);
        all.push(Reminder {
            who: key_of(state, &who)?,
            at_ms: p.at_ms,
            note: p.note.clone(),
        });
        serde_json::to_value(all).map_err(|e| RpcError::internal(e.to_string()))
    })?;
    let all = ctx
        .kernel
        .read(|conn| board.read(conn, &project, |state, _| Ok(reminders(state, &p.id))))?;
    Ok(Reminded {
        project: project.id,
        task: p.id.clone(),
        reminders: all,
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "task.subscribe",
            "Follow a task, to hear of its comments and status changes.",
            move |ctx, p: FollowParams| follow(&b, ctx, &p, true),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "task.unsubscribe",
            "Stop following a task, even one you follow without asking (you made it, were assigned, commented or were mentioned).",
            move |ctx, p: FollowParams| follow(&b, ctx, &p, false),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "task.subscribers",
            "Everyone following a task.",
            move |ctx, p: TaskParams| list(&b, ctx, &p.project, &p.id),
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "task.remind",
            "Remind someone (you, by default) of a task at a time; it lands in their inbox then.",
            move |ctx, p: RemindParams| remind(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["id", "atMs"])
        .cli_fills(&["project"]),
    );
}
