//! What lands in a person's inbox (E2), and when reminders and due dates
//! come due (E4), derived from a project's board.
//!
//! Each notification has an id made from what caused it (`comment:<task>:
//! <id>`, `assigned:<task>:<seq>`, `due:<task>:<date>`, ...), so the same
//! cause is the same notification however often the inbox is read: a
//! reminder fires once, at its time. Nothing a person did themselves
//! notifies them.

use home::Board;
use home::comments::{self, COMMENT};
use home::mentions::{self, Mention};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::subscribers::subscribers;
use crate::time::{DAY_MS, day_start_ms};
use crate::{Me, key};

/// Why something is in the inbox.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A task was assigned to you.
    Assigned,
    /// You were mentioned in a task or a comment.
    Mentioned,
    /// Someone commented on a task you follow.
    Commented,
    /// A task you follow changed status.
    Status,
    /// A task assigned to you is due within a day.
    DueSoon,
    /// A task assigned to you is past its due date.
    Overdue,
    /// A reminder you set came due.
    Reminder,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Assigned,
        Kind::Mentioned,
        Kind::Commented,
        Kind::Status,
        Kind::DueSoon,
        Kind::Overdue,
        Kind::Reminder,
    ];
}

/// One notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    /// Stable: the same cause is always the same id.
    pub id: String,
    pub kind: Kind,
    pub task: String,
    /// The task's title.
    pub title: String,
    /// Who caused it, when someone did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// When it happened or came due, in ms since the epoch; 0 when the log
    /// no longer says.
    pub at_ms: i64,
    /// The new status, the comment's text, the due date or the reminder's
    /// note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What the inbox is derived at: now, and when a seq was applied (from the
/// project's log).
#[allow(missing_debug_implementations)]
pub struct At<'a> {
    pub now_ms: i64,
    pub time_of: &'a dyn Fn(u64) -> Option<i64>,
    /// Whether a status is still open (not completed or canceled).
    pub open: &'a dyn Fn(&str) -> bool,
}

/// One reminder in a task's `reminders` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    /// Whose it is: a person's key.
    pub who: String,
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A task's reminders.
pub fn reminders(board: &Board, task: &str) -> Vec<Reminder> {
    board
        .live(task)
        .and_then(|t| t.value("reminders"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

fn mentions_me(board: &Board, me: &Me, text: &str) -> bool {
    mentions::parse(text).iter().any(|m| match m {
        Mention::Person(h) => key(board, &format!("@{h}")).as_deref() == Some(me.key.as_str()),
        _ => false,
    })
}

fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(140) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// Everything in `me`'s inbox from this board, newest first.
#[allow(clippy::too_many_lines)]
pub fn inbox(board: &Board, me: &Me, at: &At<'_>) -> Vec<Notification> {
    let mut out = Vec::new();
    let time = |seq: u64| (at.time_of)(seq).unwrap_or(0);
    for (id, task) in board.tasks.iter().filter(|(_, t)| !t.removed) {
        let title = task
            .value("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut note =
            |kind: Kind, cause: String, actor: Option<&str>, at_ms: i64, detail: Option<String>| {
                out.push(Notification {
                    id: format!(
                        "{}:{id}:{cause}",
                        serde_json::to_value(kind)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default()
                    ),
                    kind,
                    task: id.clone(),
                    title: title.clone(),
                    actor: actor.map(str::to_owned),
                    at_ms,
                    detail,
                });
            };
        let created = task.fields.values().map(|f| f.rev).min().unwrap_or(0);
        let following = subscribers(board, id).contains(&me.key);
        let assignee = task
            .value("assignee")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let mine = assignee != "none" && me.is(board, assignee);
        let status = task
            .value("status")
            .and_then(Value::as_str)
            .unwrap_or_default();

        // Work that was already finished when it was assigned asks nothing of
        // anyone: an import brings a tracker's whole past this way.
        let past = !(at.open)(status)
            && task
                .fields
                .get("status")
                .zip(task.fields.get("assignee"))
                .is_some_and(|(s, a)| s.rev <= a.rev);
        if let Some(f) = task.fields.get("assignee")
            && mine
            && !past
            && !me.is(board, &f.actor)
        {
            note(
                Kind::Assigned,
                f.rev.to_string(),
                Some(&f.actor),
                time(f.rev),
                None,
            );
        }
        if let Some(f) = task.fields.get("status")
            && following
            && f.rev > created
            && !me.is(board, &f.actor)
        {
            note(
                Kind::Status,
                f.rev.to_string(),
                Some(&f.actor),
                time(f.rev),
                Some(status.to_owned()),
            );
        }
        if let Some(f) = task.fields.get("body")
            && !me.is(board, &f.actor)
            && f.value.as_str().is_some_and(|b| mentions_me(board, me, b))
        {
            note(
                Kind::Mentioned,
                f.rev.to_string(),
                Some(&f.actor),
                time(f.rev),
                None,
            );
        }
        // Comments: appended records, then threads.
        let mut said: Vec<(String, String, i64, String)> = task
            .records
            .iter()
            .filter(|r| r.kind == "comment")
            .filter_map(|r| {
                Some((
                    format!("seq{}", r.seq),
                    r.actor.clone(),
                    r.at_ms,
                    r.entry.as_str()?.to_owned(),
                ))
            })
            .collect();
        for (cid, item) in board.collections.get(COMMENT).into_iter().flatten() {
            if let Some(c) = comments::get(board, cid).filter(|c| c.task == *id && !c.deleted) {
                said.push((cid.clone(), c.author, item.created_ms, c.body));
            }
        }
        for (cause, actor, at_ms, body) in said {
            if me.is(board, &actor) {
                continue;
            }
            if mentions_me(board, me, &body) {
                note(
                    Kind::Mentioned,
                    cause,
                    Some(&actor),
                    at_ms,
                    Some(short(&body)),
                );
            } else if following {
                note(
                    Kind::Commented,
                    cause,
                    Some(&actor),
                    at_ms,
                    Some(short(&body)),
                );
            }
        }
        // Due dates, for the assignee of open work.
        if let Some(date) = task.value("dueDate").and_then(Value::as_str)
            && mine
            && (at.open)(status)
            && let Some(start) = day_start_ms(date)
        {
            let end = start + DAY_MS;
            if at.now_ms >= end {
                note(
                    Kind::Overdue,
                    date.to_owned(),
                    None,
                    end,
                    Some(date.to_owned()),
                );
            } else if at.now_ms >= start - DAY_MS {
                note(
                    Kind::DueSoon,
                    date.to_owned(),
                    None,
                    start - DAY_MS,
                    Some(date.to_owned()),
                );
            }
        }
        for r in reminders(board, id) {
            if (0..=at.now_ms).contains(&r.at_ms)
                && key(board, &r.who).as_deref() == Some(me.key.as_str())
            {
                note(
                    Kind::Reminder,
                    r.at_ms.to_string(),
                    None,
                    r.at_ms,
                    r.note.clone(),
                );
            }
        }
    }
    out.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.id.cmp(&b.id)));
    out
}
