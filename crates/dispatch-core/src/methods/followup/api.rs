//! `followup.*`: file, list, change, finish and promote follow-ups. An
//! agent session files for its person and reaches only the follow-ups it
//! created; the person reaches all of theirs.

use kernel::Write;
use kernel::methods::{Access, Caller, Ctx, MethodTable, Transport, event, method, snapshot};
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::extract::{self, MAX_TITLE};
use super::store::{self, Followup, Origin, State};
use crate::methods::caller::operator_actor;
use crate::methods::overseer;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddParams {
    /// One line, up to 200 characters: what to do, clear on its own.
    title: String,
    /// More, in Markdown.
    body: Option<String>,
    /// The session it came from, by id or address. A session's own call
    /// is always its own.
    session: Option<String>,
    /// The run it came from. Defaults to the session's run.
    run: Option<String>,
    /// The project of `task`.
    project: Option<String>,
    /// A task it is tied to.
    task: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ListParams {
    /// Only this session's, by id or address.
    pub session: Option<String>,
    /// Only this run's.
    pub run: Option<String>,
    /// Only these states. Defaults to `open` and `snoozed`.
    pub states: Option<Vec<State>>,
    /// Every state, done and dropped included.
    pub all: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetParams {
    id: String,
    title: Option<String>,
    /// An empty body clears it.
    body: Option<String>,
    state: Option<State>,
    /// Required with `state: snoozed`, in ms since the epoch.
    snoozed_until_ms: Option<i64>,
    project: Option<String>,
    /// An empty task unties it.
    task: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdParams {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PromoteParams {
    id: String,
    /// The project the task goes in: its id, name or folder.
    project: String,
    status: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    priority: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaptureParams {
    /// A session's final message. Things to do under a heading addressed to
    /// the person, like "For you" or "Needs you", are filed; anything else
    /// is ignored.
    text: String,
    /// The session that wrote it. A session's own call is always its own;
    /// the person must name one.
    session: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct List {
    /// Newest first.
    pub followups: Vec<Followup>,
    /// How many listed are open.
    pub open: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Captured {
    /// The follow-ups filed now. Items filed before are not filed again.
    added: Vec<Followup>,
    /// How many items the message held.
    found: usize,
}

/// One follow-up changed.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FollowupChanged {
    id: String,
    /// As it is now.
    followup: Followup,
}

/// Who is calling: the person, the Overseer acting for them, or one agent
/// session.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Who {
    Person,
    Overseer(String),
    Session(String),
}

impl Who {
    fn of(ctx: &Ctx<'_>) -> Result<Who, RpcError> {
        let Some(row) = ctx.caller.session_row() else {
            return Ok(Who::Person);
        };
        ctx.kernel.read(|conn| {
            let id = sessions::store::id_of_row(conn, row)?
                .ok_or_else(|| RpcError::not_found("this session is gone"))?;
            Ok(if overseer::role::is_overseer(conn, row) {
                Who::Overseer(id)
            } else {
                Who::Session(id)
            })
        })
    }

    fn actor(&self) -> String {
        match self {
            Who::Person => operator_actor(),
            Who::Overseer(id) | Who::Session(id) => format!("session:{id}"),
        }
    }

    /// Refuse a session reaching a follow-up it did not create.
    fn may_touch(&self, f: &Followup) -> Result<(), RpcError> {
        match self {
            Who::Person | Who::Overseer(_) => Ok(()),
            Who::Session(_) if f.created_by == self.actor() => Ok(()),
            Who::Session(_) => Err(RpcError::new(
                ErrorKind::Forbidden,
                format!("follow-up `{}` is not one this session filed", f.id),
            )),
        }
    }
}

/// A session's id from its id or address, when it exists.
fn session_id(conn: &Connection, key: &str) -> Result<String, RpcError> {
    let id = key.rsplit_once('/').map_or(key, |(_, id)| id);
    conn.query_row("SELECT id FROM sessions WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .optional()?
    .ok_or_else(|| RpcError::not_found(format!("no session `{key}`")))
}

/// The run a session works for, when it is one of a run's.
fn run_of(conn: &Connection, session: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT run FROM run_sessions WHERE session = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?)
}

/// The session a call is about: a session's own, or the one the person
/// named.
fn session_for(
    conn: &Connection,
    who: &Who,
    named: Option<&str>,
) -> Result<Option<String>, RpcError> {
    match (who, named) {
        (Who::Session(own), Some(named)) if session_id(conn, named)? != *own => Err(RpcError::new(
            ErrorKind::Forbidden,
            "a session files and lists only its own follow-ups",
        )),
        (Who::Session(own), _) => Ok(Some(own.clone())),
        (Who::Person | Who::Overseer(_), Some(named)) => Ok(Some(session_id(conn, named)?)),
        (Who::Person | Who::Overseer(_), None) => Ok(None),
    }
}

fn title_of(title: &str) -> Result<String, RpcError> {
    let t = title.trim();
    if t.is_empty() || t.contains('\n') || t.chars().count() > MAX_TITLE {
        return Err(RpcError::invalid_params(format!(
            "a follow-up's title is one line of 1 to {MAX_TITLE} characters"
        )));
    }
    Ok(t.to_owned())
}

fn new_id() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the OS gives random bytes");
    let [a, b, c, d] = bytes;
    format!("f-{a:02x}{b:02x}{c:02x}{d:02x}")
}

fn blank(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

fn changed(w: &mut Write<'_>, f: &Followup) -> Result<(), RpcError> {
    w.emit(
        "followup.changed",
        &FollowupChanged {
            id: f.id.clone(),
            followup: f.clone(),
        },
    )?;
    Ok(())
}

/// Write a new follow-up and say so.
fn file(w: &mut Write<'_>, f: &Followup, key: Option<&str>) -> Result<(), RpcError> {
    store::put(w.conn(), f, key)?;
    changed(w, f)
}

/// A follow-up the caller may change, as it reads now.
fn reach(conn: &Connection, who: &Who, id: &str) -> Result<Followup, RpcError> {
    let f = store::get(conn, id)?
        .filter(|f| f.owner == operator_actor())
        .ok_or_else(|| RpcError::not_found(format!("no follow-up `{id}`")))?;
    who.may_touch(&f)?;
    Ok(f.at(kernel::now_ms()))
}

fn add(ctx: &Ctx<'_>, p: AddParams) -> Result<Followup, RpcError> {
    let who = Who::of(ctx)?;
    let title = title_of(&p.title)?;
    ctx.kernel.write(|w| {
        let session = session_for(w.conn(), &who, p.session.as_deref())?;
        let run = match (&who, p.run, &session) {
            (Who::Person | Who::Overseer(_), Some(run), _) => Some(run),
            (_, _, Some(s)) => run_of(w.conn(), s)?,
            _ => None,
        };
        let now = kernel::now_ms();
        let f = Followup {
            id: new_id(),
            title,
            body: blank(p.body),
            owner: operator_actor(),
            session,
            run,
            created_by: who.actor(),
            origin: match who {
                Who::Person => Origin::Person,
                Who::Overseer(_) | Who::Session(_) => Origin::Agent,
            },
            state: State::Open,
            snoozed_until_ms: None,
            project: blank(p.project),
            task: blank(p.task),
            created_ms: now,
            updated_ms: now,
        };
        file(w, &f, None)?;
        Ok(f)
    })
}

pub(super) fn list(ctx: &Ctx<'_>, p: &ListParams) -> Result<List, RpcError> {
    let who = Who::of(ctx)?;
    let now = kernel::now_ms();
    let states = p
        .states
        .clone()
        .unwrap_or_else(|| vec![State::Open, State::Snoozed]);
    let all = p.all.unwrap_or(false);
    let followups: Vec<Followup> = ctx.kernel.read(|conn| {
        let session = match (&who, p.session.as_deref()) {
            (Who::Session(_), _) => None,
            (Who::Person | Who::Overseer(_), named) => {
                named.map(|n| session_id(conn, n)).transpose()?
            }
        };
        Ok(store::of_owner(conn, &operator_actor())?
            .into_iter()
            .map(|f| f.at(now))
            .filter(|f| who.may_touch(f).is_ok())
            .filter(|f| session.is_none() || f.session == session)
            .filter(|f| p.run.is_none() || f.run == p.run)
            .filter(|f| all || states.contains(&f.state))
            .collect())
    })?;
    let open = followups.iter().filter(|f| f.state == State::Open).count();
    Ok(List { followups, open })
}

fn set(ctx: &Ctx<'_>, p: SetParams) -> Result<Followup, RpcError> {
    let who = Who::of(ctx)?;
    let title = p.title.as_deref().map(title_of).transpose()?;
    let now = kernel::now_ms();
    if p.state == Some(State::Snoozed) && p.snoozed_until_ms.is_none_or(|t| t <= now) {
        return Err(RpcError::invalid_params(
            "snoozing needs `snoozedUntilMs`, a time still to come",
        ));
    }
    ctx.kernel.write(|w| {
        let mut f = reach(w.conn(), &who, &p.id)?;
        if let Some(title) = title {
            f.title = title;
        }
        if let Some(body) = p.body {
            f.body = blank(Some(body));
        }
        if let Some(state) = p.state {
            f.state = state;
            f.snoozed_until_ms = (state == State::Snoozed)
                .then_some(p.snoozed_until_ms)
                .flatten();
        }
        if let Some(project) = p.project {
            f.project = blank(Some(project));
        }
        if let Some(task) = p.task {
            f.task = blank(Some(task));
        }
        f.updated_ms = now;
        file(w, &f, None)?;
        Ok(f)
    })
}

fn done(ctx: &Ctx<'_>, id: &str) -> Result<Followup, RpcError> {
    set(
        ctx,
        SetParams {
            id: id.to_owned(),
            title: None,
            body: None,
            state: Some(State::Done),
            snoozed_until_ms: None,
            project: None,
            task: None,
        },
    )
}

/// The task id and command id a promotion of follow-up `id` creates with.
/// Fixed per follow-up, so a retry after the task was made but the
/// follow-up not yet tied replays the same `task.create` instead of making
/// a second task.
pub(super) fn promotion_ids(id: &str) -> (String, String) {
    let hex = id.strip_prefix("f-").unwrap_or(id);
    (format!("t-{hex}"), format!("followup.promote:{id}"))
}

/// Drop the open and snoozed follow-ups of a project being removed, in the
/// removal's own write. `keys` are the project's id, name and folder, as
/// a follow-up may name it by any. Done ones keep their history.
pub fn drop_for_project(w: &mut Write<'_>, keys: &[&str]) -> Result<usize, RpcError> {
    let now = kernel::now_ms();
    let open: Vec<Followup> = store::of_owner(w.conn(), &operator_actor())?
        .into_iter()
        .filter(|f| matches!(f.state, State::Open | State::Snoozed))
        .filter(|f| f.project.as_deref().is_some_and(|p| keys.contains(&p)))
        .collect();
    for mut f in open.iter().cloned() {
        f.state = State::Dropped;
        f.snoozed_until_ms = None;
        f.updated_ms = now;
        file(w, &f, None)?;
    }
    Ok(open.len())
}

/// Make a follow-up a task: create it with `task.create`, tie the
/// follow-up to it and mark the follow-up done. Only the person calls it
/// (`Access::Operator`), so creating the task as them grants nothing. The
/// two steps write to different stores, so the create is made safe to
/// retry (`promotion_ids`) rather than shared in one transaction.
fn promote(ctx: &Ctx<'_>, p: &PromoteParams) -> Result<Value, RpcError> {
    let who = Who::of(ctx)?;
    let f = ctx.kernel.read(|conn| reach(conn, &who, &p.id))?;
    if let Some(task) = &f.task {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("follow-up `{}` is already tied to task `{task}`", f.id),
        ));
    }
    let mut body = f.body.clone().unwrap_or_default();
    if let Some(session) = &f.session {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str("Follow-up from session `");
        body.push_str(session);
        body.push_str("`.");
    }
    let (task_id, cid) = promotion_ids(&f.id);
    let mut params = json!({ "project": p.project, "title": f.title, "id": task_id, "cid": cid });
    if !body.is_empty() {
        params["body"] = json!(body);
    }
    if let Some(status) = &p.status {
        params["status"] = json!(status);
    }
    if let Some(priority) = &p.priority {
        params["priority"] = json!(priority);
    }
    let person = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel: ctx.kernel,
        stream: None,
    };
    let made = ctx.kernel.table().call(&person, "task.create", params)?;
    let task = made["task"]["id"]
        .as_str()
        .ok_or_else(|| RpcError::internal("`task.create` answered without a task id"))?
        .to_owned();
    let project = made["task"]["project"]
        .as_str()
        .unwrap_or(&p.project)
        .to_owned();
    let followup = set(
        ctx,
        SetParams {
            id: f.id,
            title: None,
            body: None,
            state: Some(State::Done),
            snoozed_until_ms: None,
            project: Some(project),
            task: Some(task),
        },
    )?;
    Ok(json!({ "followup": followup, "task": made["task"] }))
}

/// File the follow-ups in a final message, once each per session.
pub(super) fn capture_in(
    w: &mut Write<'_>,
    session: &str,
    run: Option<&str>,
    text: &str,
) -> Result<(Vec<Followup>, usize), RpcError> {
    let found = extract::extract(text);
    let mut added = Vec::new();
    let now = kernel::now_ms();
    for item in &found {
        let key = extract::key(&item.title);
        if key.is_empty() || store::captured(w.conn(), session, &key)?.is_some() {
            continue;
        }
        let f = Followup {
            id: new_id(),
            title: item.title.clone(),
            body: item.body.clone(),
            owner: operator_actor(),
            session: Some(session.to_owned()),
            run: run.map(str::to_owned),
            created_by: format!("session:{session}"),
            origin: Origin::Captured,
            state: State::Open,
            snoozed_until_ms: None,
            project: None,
            task: None,
            created_ms: now,
            updated_ms: now,
        };
        file(w, &f, Some(&key))?;
        added.push(f);
    }
    Ok((added, found.len()))
}

fn capture(ctx: &Ctx<'_>, p: &CaptureParams) -> Result<Captured, RpcError> {
    let who = Who::of(ctx)?;
    ctx.kernel.write(|w| {
        let session = session_for(w.conn(), &who, p.session.as_deref())?
            .ok_or_else(|| RpcError::invalid_params("name the `session` whose message this is"))?;
        let run = run_of(w.conn(), &session)?;
        let (added, found) = capture_in(w, &session, run.as_deref(), &p.text)?;
        Ok(Captured { added, found })
    })
}

pub(super) fn register(table: &mut MethodTable) {
    table.add_event(event::<FollowupChanged>(
        "followup.changed",
        "A follow-up was filed or changed.",
        "Replace the element of `followups` with this `id` by `followup`, or append it.",
    ));
    table.add_snapshot(snapshot("followups", |conn| {
        let now = kernel::now_ms();
        Ok(store::of_owner(conn, &operator_actor())?
            .into_iter()
            .map(|f| f.at(now))
            .filter(|f| matches!(f.state, State::Open | State::Snoozed))
            .collect::<Vec<_>>())
    }));
    table.add(
        method(
            "followup.add",
            "File a follow-up: something your person must do themselves, such as a decision, an \
             approval or a key only they have. Write it so it makes sense on its own, with no \
             \"the test above\". An agent's own remaining steps never go here. It is tied to the \
             session (and run) that filed it.",
            |ctx, p: AddParams| add(ctx, p),
        )
        .access(Access::Session)
        .positional(&["title"]),
    );
    table.add(
        method(
            "followup.list",
            "Your follow-ups, newest first: open and snoozed by default. A session sees only the \
             ones it filed.",
            |ctx, p: ListParams| list(ctx, &p),
        )
        .reads()
        .access(Access::Session),
    );
    table.add(
        method(
            "followup.set",
            "Change a follow-up: its title, body, state (`open`, `done`, `dropped`, `snoozed` \
             with `snoozedUntilMs`) or task.",
            |ctx, p: SetParams| set(ctx, p),
        )
        .access(Access::Session)
        .positional(&["id"]),
    );
    table.add(
        method(
            "followup.done",
            "Mark a follow-up done.",
            |ctx, p: IdParams| done(ctx, &p.id),
        )
        .access(Access::Session)
        .positional(&["id"]),
    );
    table.add(
        method(
            "followup.promote",
            "Make a follow-up a task in a project. The follow-up is tied to the task and marked \
             done. The person's alone: the Overseer creates tasks through `overseer.createTask`, \
             which asks its person, then ties the follow-up with `followup.set`.",
            |ctx, p: PromoteParams| promote(ctx, &p),
        )
        .access(Access::Operator)
        .positional(&["id", "project"]),
    );
    table.add(
        method(
            "followup.capture",
            "File what a session's final message asks of its person: the list under a heading \
             like \"For you\" or \"You need to\". Each is filed once per session.",
            |ctx, p: CaptureParams| capture(ctx, &p),
        )
        .access(Access::Session),
    );
}
