//! `notification.*` (E2): your inbox across every project you may read,
//! derived from each board by `notify::inbox`, with the marks you made
//! (read, snoozed, archived, deleted) from the machine database.

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::{ErrorKind, RpcError};
use notify::Me;
use notify::inbox::{At, Kind, Notification, inbox};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::{self, Marks};
use crate::methods::caller::me_actor;
use crate::methods::project::{self, Project};
use crate::methods::task::board::Board;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ListParams {
    /// Only this project's.
    pub project: Option<String>,
    /// Only these kinds.
    pub kinds: Option<Vec<Kind>>,
    /// Only unread ones.
    pub unread: Option<bool>,
    /// Include archived ones.
    pub archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MarkParams {
    project: String,
    /// The notification.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SnoozeParams {
    project: String,
    id: String,
    /// Until when, in ms since the epoch.
    until_ms: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArchiveParams {
    project: String,
    id: String,
    /// `false` brings it back. Defaults to `true`.
    archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadAllParams {
    /// Only this project's.
    project: Option<String>,
}

/// One notification as your inbox shows it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Item {
    pub project: String,
    #[serde(flatten)]
    pub notification: Notification,
    pub read: bool,
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<i64>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Inbox {
    /// Newest first.
    pub notifications: Vec<Item>,
    /// How many shown are unread.
    pub unread: usize,
}

/// A mark changed on one of your notifications.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct NotificationChanged {
    person: String,
    project: String,
    id: String,
}

/// Every notification `actor` has in `project`, and when.
pub(super) fn derive(
    board: &Board,
    project: &Project,
    actor: &str,
    now_ms: i64,
) -> Result<Vec<Notification>, RpcError> {
    let model = crate::homes::status_model(std::path::Path::new(&project.path)).or_else(|_| {
        home::model::StatusModel::from_config(&Value::Null).map_err(RpcError::internal)
    })?;
    let device = board.links.secrets().device_id();
    board.read_replica(project, |log| {
        let time_of = |seq: u64| {
            log.entries_after(seq.saturating_sub(1), 1)
                .ok()?
                .first()
                .filter(|e| e.n == seq)
                .map(|e| e.at_ms)
        };
        let open = |status: &str| !model.is_done(status);
        let state = log.state();
        Ok(inbox(
            state,
            &Me::at(state, actor, device.as_deref()),
            &At {
                now_ms,
                time_of: &time_of,
                open: &open,
            },
        ))
    })
}

/// The projects whose notifications the caller may see: every one they
/// may read, or the one named.
pub(super) fn readable(ctx: &Ctx<'_>, only: Option<&str>) -> Result<Vec<Project>, RpcError> {
    if let Some(key) = only {
        return Ok(vec![Board::project_to_read(ctx, key)?]);
    }
    let all = ctx.kernel.read(project::all)?;
    let mut out = Vec::new();
    for p in all {
        match Board::project_to_read(ctx, &p.id) {
            Ok(p) => out.push(p),
            Err(e) if e.kind == ErrorKind::Forbidden => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Your inbox now, with every mark, filtered as asked.
pub(super) fn list(board: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<Inbox, RpcError> {
    let actor = me_actor(ctx)?;
    let now_ms = kernel::now_ms();
    let projects = readable(ctx, p.project.as_deref())?;
    let marks = ctx.kernel.read(|conn| store::marks(conn, &actor))?;
    let archived = p.archived.unwrap_or(false);
    let mut out = Vec::new();
    for project in &projects {
        for n in derive(board, project, &actor, now_ms)? {
            let m = marks
                .get(&(project.id.clone(), n.id.clone()))
                .cloned()
                .unwrap_or_default();
            if !m.shows(now_ms, archived)
                || p.unread.unwrap_or(false) && m.read
                || p.kinds.as_ref().is_some_and(|k| !k.contains(&n.kind))
            {
                continue;
            }
            out.push(Item {
                project: project.id.clone(),
                notification: n,
                read: m.read,
                archived: m.archived,
                snoozed_until_ms: m.snoozed_until_ms.filter(|t| *t > now_ms),
            });
        }
    }
    out.sort_by(|a, b| {
        b.notification
            .at_ms
            .cmp(&a.notification.at_ms)
            .then_with(|| a.notification.id.cmp(&b.notification.id))
    });
    let unread = out.iter().filter(|i| !i.read).count();
    Ok(Inbox {
        notifications: out,
        unread,
    })
}

/// Change the marks on one of your notifications, which must be in your
/// inbox now.
fn mark(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &str,
    id: &str,
    change: impl Fn(&mut Marks),
) -> Result<Value, RpcError> {
    let actor = me_actor(ctx)?;
    let project = Board::project_to_read(ctx, project)?;
    if !derive(board, &project, &actor, kernel::now_ms())?
        .iter()
        .any(|n| n.id == id)
    {
        return Err(RpcError::not_found(format!(
            "no notification `{id}` for you in `{}`",
            project.name
        )));
    }
    ctx.kernel.write(|w| {
        let mut m = store::marks(w.conn(), &actor)?
            .remove(&(project.id.clone(), id.to_owned()))
            .unwrap_or_default();
        change(&mut m);
        store::put(w.conn(), &actor, &project.id, id, &m)?;
        w.emit(
            "notification.changed",
            &NotificationChanged {
                person: actor.clone(),
                project: project.id.clone(),
                id: id.to_owned(),
            },
        )?;
        Ok(serde_json::json!({ "project": project.id, "id": id }))
    })
}

fn read_all(board: &Board, ctx: &Ctx<'_>, p: &ReadAllParams) -> Result<Value, RpcError> {
    let shown = list(
        board,
        ctx,
        &ListParams {
            project: p.project.clone(),
            unread: Some(true),
            ..ListParams::default()
        },
    )?;
    let actor = me_actor(ctx)?;
    ctx.kernel.write(|w| {
        let mut all = store::marks(w.conn(), &actor)?;
        for item in &shown.notifications {
            let key = (item.project.clone(), item.notification.id.clone());
            let mut m = all.remove(&key).unwrap_or_default();
            m.read = true;
            store::put(w.conn(), &actor, &key.0, &key.1, &m)?;
            w.emit(
                "notification.changed",
                &NotificationChanged {
                    person: actor.clone(),
                    project: key.0,
                    id: key.1,
                },
            )?;
        }
        Ok(serde_json::json!({ "read": shown.notifications.len() }))
    })
}

fn add_mark(
    table: &mut MethodTable,
    board: &Board,
    name: &'static str,
    doc: &'static str,
    set: fn(&mut Marks),
) {
    let b = board.clone();
    table.add(
        method(name, doc, move |ctx, p: MarkParams| {
            mark(&b, ctx, &p.project, &p.id, set)
        })
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    table.add_event(event::<NotificationChanged>(
        "notification.changed",
        "Someone read, snoozed, archived or deleted one of their notifications.",
        "Read the person's inbox again with `notification.list`.",
    ));
    let b = board.clone();
    table.add(
        method(
            "notification.list",
            "Your inbox: assigned, mentioned, commented, status changes, due dates and reminders, newest first.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .access(Access::Session),
    );
    add_mark(
        table,
        board,
        "notification.read",
        "Mark a notification read.",
        |m| {
            m.read = true;
        },
    );
    add_mark(
        table,
        board,
        "notification.unread",
        "Mark a notification unread.",
        |m| {
            m.read = false;
        },
    );
    add_mark(
        table,
        board,
        "notification.delete",
        "Delete a notification. Its cause never notifies you again.",
        |m| m.deleted = true,
    );
    let b = board.clone();
    table.add(
        method(
            "notification.snooze",
            "Hide a notification until a time; it comes back unread then.",
            move |ctx, p: SnoozeParams| {
                mark(&b, ctx, &p.project, &p.id, |m| {
                    m.snoozed_until_ms = Some(p.until_ms);
                    m.read = false;
                    m.delivered = false;
                })
            },
        )
        .access(Access::Session)
        .positional(&["id", "untilMs"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "notification.archive",
            "Archive a notification, or bring it back with `archived: false`.",
            move |ctx, p: ArchiveParams| {
                let archived = p.archived.unwrap_or(true);
                mark(&b, ctx, &p.project, &p.id, |m| m.archived = archived)
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "notification.readAll",
            "Mark every notification in your inbox read.",
            move |ctx, p: ReadAllParams| read_all(&b, ctx, &p),
        )
        .access(Access::Session),
    );
}
