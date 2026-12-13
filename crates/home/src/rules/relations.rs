//! Relations between tasks: `blocks` read from `blockedBy`, `relatedTo`
//! kept symmetric, a duplicate's subscribers copied to its original, and a
//! parent's sub-issue progress.
//!
//! What the rules change on other tasks is decided here as values (`Follow`)
//! and applied by the rules; what reads derive takes the board and returns.

use std::collections::{BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::model::{Fields, StatusModel};
use crate::rules::{Board, Task};

/// A change the rules make to another task because of this one.
pub type Follow = (String, Fields);

fn texts(task: Option<&Task>, field: &str) -> Vec<String> {
    task.and_then(|t| t.value(field))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn text<'t>(task: &'t Task, field: &str) -> Option<&'t str> {
    task.value(field).and_then(Value::as_str)
}

/// The tasks `id` blocks: every live task naming it in `blockedBy`.
pub fn blocks(board: &Board, id: &str) -> Vec<String> {
    board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed && texts(Some(t), "blockedBy").iter().any(|b| b == id))
        .map(|(other, _)| other.clone())
        .collect()
}

/// A parent's sub-issues: how many, and how many are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Progress {
    pub total: usize,
    pub done: usize,
}

/// The live tasks whose `parent` is `id`.
pub fn children<'b>(board: &'b Board, id: &str) -> impl Iterator<Item = (&'b String, &'b Task)> {
    board
        .tasks
        .iter()
        .filter(move |(_, t)| !t.removed && text(t, "parent") == Some(id))
}

/// `id`'s sub-issue progress; `None` when it has no children.
pub fn progress(board: &Board, model: &StatusModel, id: &str) -> Option<Progress> {
    let (mut total, mut done) = (0, 0);
    for (_, child) in children(board, id) {
        total += 1;
        if text(child, "status").is_some_and(|s| model.is_done(s)) {
            done += 1;
        }
    }
    (total > 0).then_some(Progress { total, done })
}

/// `blocks` and `progress` for every task, from one pass over the board,
/// so a list does not rescan the board per task.
#[derive(Debug, Default)]
pub struct Related {
    blocks: HashMap<String, Vec<String>>,
    progress: HashMap<String, Progress>,
}

impl Related {
    pub fn of(board: &Board, model: &StatusModel) -> Related {
        let mut out = Related::default();
        for (id, task) in board.tasks.iter().filter(|(_, t)| !t.removed) {
            let mut named = texts(Some(task), "blockedBy");
            named.sort_unstable();
            named.dedup();
            for blocker in named {
                out.blocks.entry(blocker).or_default().push(id.clone());
            }
            if let Some(parent) = text(task, "parent") {
                let p = out
                    .progress
                    .entry(parent.to_owned())
                    .or_insert(Progress { total: 0, done: 0 });
                p.total += 1;
                if text(task, "status").is_some_and(|s| model.is_done(s)) {
                    p.done += 1;
                }
            }
        }
        out
    }

    /// What [`blocks`] gives for `id`.
    pub fn blocks(&self, id: &str) -> Vec<String> {
        self.blocks.get(id).cloned().unwrap_or_default()
    }

    /// What [`progress`] gives for `id`.
    pub fn progress(&self, id: &str) -> Option<Progress> {
        self.progress.get(id).copied()
    }
}

/// The parent to close now that `child` is done: every one of its children
/// is done and it is not. For a project that closes parents by config.
pub fn parent_to_close(board: &Board, model: &StatusModel, child: &str) -> Option<String> {
    let parent = text(board.live(child)?, "parent")?;
    let open = board
        .live(parent)
        .and_then(|p| text(p, "status"))
        .is_some_and(|s| !model.is_done(s));
    let all_done = progress(board, model, parent).is_some_and(|p| p.done == p.total);
    (open && all_done).then(|| parent.to_owned())
}

/// The open children to close now that `parent` is done.
pub fn children_to_close(board: &Board, model: &StatusModel, parent: &str) -> Vec<String> {
    children(board, parent)
        .filter(|(_, t)| text(t, "status").is_some_and(|s| !model.is_done(s)))
        .map(|(id, _)| id.clone())
        .collect()
}

/// `relatedTo` on the other side: `id` is added to each task it now names
/// and taken off each it no longer does. `before` is what `id` held.
pub fn mirror_related(board: &Board, id: &str, before: &[String], after: &[String]) -> Vec<Follow> {
    let before: BTreeSet<&String> = before.iter().collect();
    let after: BTreeSet<&String> = after.iter().collect();
    let mut follow = Vec::new();
    for other in before.symmetric_difference(&after) {
        let Some(task) = board.live(other).filter(|_| *other != id) else {
            continue;
        };
        let mut related = texts(Some(task), "relatedTo");
        let has = related.iter().any(|r| r == id);
        if after.contains(other) && !has {
            related.push(id.to_owned());
        } else if !after.contains(other) && has {
            related.retain(|r| r != id);
        } else {
            continue;
        }
        follow.push((
            (*other).clone(),
            Fields::from([("relatedTo".to_owned(), Value::from(related))]),
        ));
    }
    follow
}

/// A duplicate's subscribers added to its original's.
pub fn copy_subscribers(board: &Board, duplicate: &Fields, original: &str) -> Vec<Follow> {
    let Some(target) = board.live(original) else {
        return Vec::new();
    };
    let mut subs = texts(Some(target), "subscribers");
    let extra: Vec<String> = duplicate
        .get("subscribers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !subs.iter().any(|have| have == s))
        .map(str::to_owned)
        .collect();
    if extra.is_empty() {
        return Vec::new();
    }
    subs.extend(extra);
    vec![(
        original.to_owned(),
        Fields::from([("subscribers".to_owned(), Value::from(subs))]),
    )]
}

/// What a change to `id` (already applied, with `fresh` the fields that
/// changed and `related_before` its `relatedTo` before) asks of other tasks.
pub fn follow(board: &Board, id: &str, fresh: &Fields, related_before: &[String]) -> Vec<Follow> {
    let mut out = Vec::new();
    if fresh.contains_key("relatedTo") {
        let after = texts(board.live(id), "relatedTo");
        out.extend(mirror_related(board, id, related_before, &after));
    }
    if let Some(Value::String(original)) = fresh.get("duplicateOf")
        && original != id
    {
        let mut all = Fields::new();
        if let Some(task) = board.live(id) {
            all.extend(
                task.fields
                    .iter()
                    .map(|(k, f)| (k.clone(), f.value.clone())),
            );
        }
        out.extend(copy_subscribers(board, &all, original));
    }
    out
}

/// The related list a task holds now, before a change.
pub fn related_of(board: &Board, id: &str) -> Vec<String> {
    texts(board.live(id), "relatedTo")
}

impl super::Step<'_> {
    /// Set `fields` (and `updated`) on a live task and say so.
    pub(super) fn touch(&mut self, id: &str, mut fields: Fields) {
        fields.insert("updated".into(), Value::from(super::iso(self.stamp.at_ms)));
        let updates: Vec<(String, super::FieldState)> = fields
            .iter()
            .map(|(k, v)| (k.clone(), self.field(v)))
            .collect();
        if let Some(task) = self.board.tasks.get_mut(id) {
            task.fields.extend(updates);
        }
        self.events.push(super::HomeEvent::Changed {
            id: id.to_owned(),
            rev: self.stamp.seq,
            actor: self.stamp.actor.clone(),
            fields,
        });
    }

    /// Make the changes a change to `id` asks of other tasks.
    pub(super) fn follow(&mut self, id: &str, fresh: &Fields, related_before: &[String]) {
        for (other, fields) in follow(self.board, id, fresh, related_before) {
            self.touch(&other, fields);
        }
    }
}

#[cfg(test)]
mod tests;
