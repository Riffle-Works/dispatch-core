//! The trash: a removed task is kept for thirty days and can be restored,
//! then purged. And the housekeeping a project's config asks for: closed
//! tasks archive themselves, stale ones close.
//!
//! A trashed task leaves `tasks` for `trash`, so everything that reads the
//! board's tasks stops seeing it with no change; restoring puts it back as
//! it was. The deciders at the bottom take the board and today and return
//! what to change, for the caller to send as commands.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Fields, StatusModel};
use crate::rules::{Ack, Board, HomeEvent, Refusal, ReleaseReason, Step, Task, applied, head};

/// The oldest rules that can apply `Trash`, `Restore` and `Purge`.
pub const TRASH_RULES: u32 = 6;
/// How long a trashed task can be restored.
pub const KEEP_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A task in the trash, as it was when it was trashed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trashed {
    pub task: Task,
    pub at_ms: i64,
    pub actor: String,
}

/// A trashed task as a list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrashedTask {
    pub id: String,
    pub title: String,
    pub number: Option<u64>,
    pub trashed_at_ms: i64,
    pub trashed_by: String,
    /// When it is purged and can no longer be restored.
    pub purge_at_ms: i64,
}

/// What the trash holds, newest first.
pub fn list(board: &Board) -> Vec<TrashedTask> {
    let mut out: Vec<TrashedTask> = board
        .trash
        .iter()
        .map(|(id, t)| TrashedTask {
            id: id.clone(),
            title: t
                .task
                .value("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            number: t.task.value("number").and_then(Value::as_u64),
            trashed_at_ms: t.at_ms,
            trashed_by: t.actor.clone(),
            purge_at_ms: t.at_ms + KEEP_DAYS * DAY_MS,
        })
        .collect();
    out.sort_by_key(|t| std::cmp::Reverse(t.trashed_at_ms));
    out
}

/// The trashed task `text` names: its id, or its number in `key`'s project.
pub fn find(board: &Board, key: &str, text: &str) -> Option<String> {
    if board.trash.contains_key(text) {
        return Some(text.to_owned());
    }
    let (asked, number) = crate::model::keys::parse_key(text)?;
    if !asked.eq_ignore_ascii_case(key) {
        return None;
    }
    board
        .trash
        .iter()
        .find(|(_, t)| t.task.value("number").and_then(Value::as_u64) == Some(number))
        .map(|(id, _)| id.clone())
}

impl Step<'_> {
    pub(super) fn trash(&mut self, id: &str) -> Ack {
        if self.board.live(id).is_none() {
            return Ack::Refused(Refusal::UnknownTask { id: id.to_owned() });
        }
        let Some(task) = self.board.tasks.remove(id) else {
            return Ack::Refused(Refusal::UnknownTask { id: id.to_owned() });
        };
        self.board.trash.insert(
            id.to_owned(),
            Trashed {
                task,
                at_ms: self.stamp.at_ms,
                actor: self.stamp.actor.clone(),
            },
        );
        self.events.push(HomeEvent::Removed {
            id: id.to_owned(),
            rev: self.stamp.seq,
        });
        if let Some(claim) = self.board.claims.remove(id) {
            self.events.push(HomeEvent::ClaimReleased {
                task: id.to_owned(),
                holder: claim.holder,
                reason: ReleaseReason::Removed,
                rev: self.stamp.seq,
            });
        }
        applied(self.stamp.seq)
    }

    pub(super) fn restore(&mut self, id: &str) -> Ack {
        let Some(trashed) = self.board.trash.remove(id) else {
            return Ack::Refused(Refusal::UnknownTask { id: id.to_owned() });
        };
        let fields: Fields = trashed
            .task
            .fields
            .iter()
            .map(|(k, f)| (k.clone(), f.value.clone()))
            .collect();
        self.board.tasks.insert(id.to_owned(), trashed.task);
        // Subscribers add a task on `task.created`: it is back as it was.
        self.events.push(HomeEvent::Created {
            id: id.to_owned(),
            rev: self.stamp.seq,
            actor: self.stamp.actor.clone(),
            fields,
        });
        applied(self.stamp.seq)
    }

    /// Purge what was trashed before `before_ms`: it becomes a tombstone,
    /// its id never reused.
    pub(super) fn purge(&mut self, before_ms: i64) -> Ack {
        let old: Vec<String> = self
            .board
            .trash
            .iter()
            .filter(|(_, t)| t.at_ms < before_ms)
            .map(|(id, _)| id.clone())
            .collect();
        if old.is_empty() {
            return applied(head(self.stamp));
        }
        for id in old {
            self.board.trash.remove(&id);
            self.board.tasks.insert(
                id.clone(),
                Task {
                    removed: true,
                    ..Task::default()
                },
            );
            self.events.push(HomeEvent::Removed {
                id,
                rev: self.stamp.seq,
            });
        }
        applied(self.stamp.seq)
    }
}

/// Before when a trashed task is purged on `now_ms`.
pub fn purge_before(now_ms: i64) -> i64 {
    now_ms - KEEP_DAYS * DAY_MS
}

/// When a task was last changed, from its `updated` field.
fn updated_ms(task: &Task) -> Option<i64> {
    let text = task.value("updated").and_then(Value::as_str)?;
    let at =
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
}

fn status(task: &Task) -> &str {
    task.value("status").and_then(Value::as_str).unwrap_or("")
}

/// Closed tasks not archived and unchanged for `days`: to archive.
pub fn to_archive(board: &Board, model: &StatusModel, now_ms: i64, days: i64) -> Vec<String> {
    let cutoff = now_ms - days * DAY_MS;
    board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed && model.is_done(status(t)))
        .filter(|(_, t)| t.value("archivedAt").is_none_or(Value::is_null))
        .filter(|(_, t)| updated_ms(t).is_some_and(|at| at < cutoff))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Tasks not started (triage, backlog, unstarted) and unchanged for
/// `days`: to close as stale.
pub fn to_close_stale(board: &Board, model: &StatusModel, now_ms: i64, days: i64) -> Vec<String> {
    let cutoff = now_ms - days * DAY_MS;
    board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed && t.value("kind").is_none_or(|k| k == "task"))
        .filter(|(_, t)| matches!(model.kind_of(status(t)), "triage" | "backlog" | "unstarted"))
        .filter(|(_, t)| updated_ms(t).is_some_and(|at| at < cutoff))
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
mod tests;
