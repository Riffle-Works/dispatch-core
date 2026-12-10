//! Asked-for work beyond a pass: exporting tasks that are not on the
//! service yet, importing every issue, and the reports that go with them
//! (coverage: what is mirrored and why the rest is not; capacity: how full
//! the workspace is).
//!
//! Linking never sends existing tasks; an export is how they go, and only
//! the ones asked for. On Linear's Free plan a workspace holds 250 issues
//! that are not archived, so an export stops when it would pass the room
//! left and reports every task it did not send.

use std::collections::{BTreeMap, BTreeSet};

use home::model::StatusModel;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{Local, LocalTask, Pass, Summary, iso};
use crate::map::Unmapped;
use crate::merge::millis;
use crate::state::SyncState;
use crate::tracker::{Provider, Tracker};
use crate::workspace::{ContainerKind, Counts, TeamCount};

/// Issues a Free workspace holds that are not archived.
pub const FREE_LIMIT: u64 = 250;

/// How full the workspace is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    pub teams: Vec<TeamCount>,
    /// Issues not archived, across every team: what the limit counts.
    pub active: u64,
    /// `free`, `paid`, or `unknown` when the plan could not be read.
    pub plan: String,
    /// The most issues the workspace holds, when there is a limit.
    pub limit: Option<u64>,
    /// Issues that can still be made, when there is a limit.
    pub room: Option<u64>,
    /// Completed and canceled issues not archived: archiving them in
    /// Linear frees this much room.
    pub archivable: u64,
    /// A closed count stopped short, so `archivable` is at least this.
    pub truncated: bool,
}

/// The capacity counts make. `limit` overrides the plan's (a workspace
/// whose plan cannot be read, say).
pub fn capacity(counts: &Counts, limit: Option<u64>) -> Capacity {
    let active = counts.teams.iter().map(|t| t.active).sum();
    let plan = match counts.free {
        Some(true) => "free",
        Some(false) => "paid",
        None => "unknown",
    };
    let limit = limit.or((counts.free == Some(true)).then_some(FREE_LIMIT));
    Capacity {
        teams: counts.teams.clone(),
        active,
        plan: plan.into(),
        limit,
        room: limit.map(|l| l.saturating_sub(active)),
        archivable: counts.teams.iter().map(|t| t.completed + t.canceled).sum(),
        truncated: counts.truncated,
    }
}

/// Which tasks an export considers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Tasks that are not finished.
    #[default]
    Open,
    /// Finished ones too. Archived tasks never go.
    All,
}

/// A task an export or the sync leaves where it is, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Left {
    pub task: String,
    pub title: String,
    /// `linked`, `derived` (made from a pull request or a mirror),
    /// `finished`, `archived`, `container` (a kind this connection does not
    /// sync), `notFound`, `atCapacity`; for coverage also `heldBack` (made
    /// before the link: an export sends it), `pending` (the next pass
    /// sends it) and `badLink` (an `external` that is not a valid id).
    pub reason: String,
}

/// What an export will send, in order, and what it leaves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportPlan {
    /// Issues to make, in order.
    pub issues: Vec<String>,
    /// Projects, then milestones, to make (container sync only).
    pub containers: Vec<String>,
    pub left: Vec<Left>,
}

fn text<'a>(t: &'a LocalTask, field: &str) -> &'a str {
    t.fields.get(field).and_then(Value::as_str).unwrap_or("")
}

fn left(t: &LocalTask, reason: &str) -> Left {
    Left {
        task: t.id.clone(),
        title: text(t, "title").to_owned(),
        reason: reason.into(),
    }
}

/// Why a task is not on the service, or `None` when it is linked.
fn unlinked_reason(t: &LocalTask, provider: Provider, containers: bool) -> Option<&'static str> {
    let external = text(t, "external");
    let prefix = format!("{}:", provider.word());
    if let Some(id) = external.strip_prefix(&prefix) {
        return (!provider.valid_id(id)).then_some("badLink");
    }
    if external.starts_with("linear-project:") || external.starts_with("linear-milestone:") {
        return None;
    }
    if t.fields.get("derivedFrom").is_some_and(|v| !v.is_null()) {
        return Some("derived");
    }
    let kind = text(t, "kind");
    if kind != "task" && !(containers && ContainerKind::of_task_kind(kind).is_some()) {
        return Some("container");
    }
    None
}

/// Plan an export: `ask` names the tasks (all of the board's when
/// `None`), `room` is how many issues may still be made.
pub fn plan(
    tasks: &[LocalTask],
    provider: Provider,
    model: &StatusModel,
    ask: Option<&[String]>,
    scope: Scope,
    containers: bool,
    room: Option<u64>,
) -> ExportPlan {
    let mut out = ExportPlan::default();
    let by_id: BTreeMap<&str, &LocalTask> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut order: Vec<&LocalTask> = match ask {
        Some(ids) => {
            let mut seen = BTreeSet::new();
            let mut found = Vec::new();
            for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
                match by_id.get(id.as_str()) {
                    Some(t) => found.push(*t),
                    None => out.left.push(Left {
                        task: id.clone(),
                        title: String::new(),
                        reason: "notFound".into(),
                    }),
                }
            }
            found
        }
        None => tasks.iter().collect(),
    };
    if ask.is_none() {
        order.sort_by_key(|t| (millis(text(t, "created")).unwrap_or(0), t.id.clone()));
    }
    let mut room = room;
    for t in order {
        let reason = match unlinked_reason(t, provider, containers) {
            None if !text(t, "external").is_empty() => Some("linked"),
            other => other,
        };
        let reason = reason.or_else(|| {
            if t.fields.get("archivedAt").is_some_and(|v| !v.is_null()) {
                Some("archived")
            } else if scope == Scope::Open && model.is_done(text(t, "status")) {
                Some("finished")
            } else {
                None
            }
        });
        if let Some(r) = reason {
            out.left.push(left(t, r));
            continue;
        }
        if text(t, "kind") != "task" {
            out.containers.push(t.id.clone());
            continue;
        }
        if room == Some(0) {
            out.left.push(left(t, "atCapacity"));
            continue;
        }
        room = room.map(|r| r - 1);
        out.issues.push(t.id.clone());
    }
    out.containers.sort_by_key(|id| {
        by_id
            .get(id.as_str())
            .is_some_and(|t| text(t, "kind") == "milestone")
    });
    out
}

/// What is mirrored, and why the rest is not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// Tasks on the board, not counting derived ones.
    pub total: usize,
    pub linked: usize,
    pub not_linked: usize,
    /// Derived tasks (pull-request reviews, mirrors): never sent.
    pub derived: usize,
    /// Linked tasks by kind.
    pub by_kind: BTreeMap<String, usize>,
    /// Every task that is not linked (derived ones aside), and why.
    pub unlinked: Vec<Left>,
    /// Values the sync could not map, until someone maps them.
    pub unmapped: Vec<Unmapped>,
}

/// Coverage of a board against a connection's state.
pub fn coverage(
    tasks: &[LocalTask],
    provider: Provider,
    state: &SyncState,
    containers: bool,
) -> Coverage {
    let mut c = Coverage {
        unmapped: state.unmapped.clone(),
        ..Coverage::default()
    };
    let since = state.bootstrapped.as_deref().and_then(millis);
    let container_since = state.containers_from.as_deref().and_then(millis);
    for t in tasks {
        match unlinked_reason(t, provider, containers) {
            Some("derived") => c.derived += 1,
            None if !text(t, "external").is_empty() => {
                c.linked += 1;
                *c.by_kind.entry(text(t, "kind").to_owned()).or_default() += 1;
            }
            other => {
                let made = millis(text(t, "created")).unwrap_or(0);
                let from = if text(t, "kind") == "task" {
                    since
                } else {
                    container_since
                };
                let reason = other.unwrap_or(match from {
                    Some(f) if made >= f => "pending",
                    _ => "heldBack",
                });
                c.not_linked += 1;
                c.unlinked.push(left(t, reason));
            }
        }
    }
    c.total = c.linked + c.not_linked;
    c.unlinked
        .sort_by(|a, b| (&a.reason, &a.title).cmp(&(&b.reason, &b.title)));
    c
}

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Make issues for these tasks, in order. A connection that has not
    /// had its first pass is linked first, so nothing else is sent.
    pub fn export(mut self, ids: &[String]) -> Summary {
        let mut s = Summary::default();
        if self.state.bootstrapped.is_none() {
            self.baseline(&mut s);
        }
        let Ok(tasks) = self.tasks(&mut s) else {
            return s;
        };
        // Parents first, so a sub-issue is made under its parent's issue.
        let mut order: Vec<&String> = ids.iter().collect();
        order.sort_by_key(|id| {
            tasks
                .iter()
                .find(|t| &t.id == *id)
                .map_or(0, |t| crate::structure::depth(&tasks, t))
        });
        for id in order {
            let Ok(now) = self.tasks(&mut s) else {
                return s;
            };
            let Some(task) = now.iter().find(|t| &t.id == id) else {
                s.errors.push(format!("{id}: no such task"));
                continue;
            };
            if self.create_remote(task, &mut s).is_err() {
                return s;
            }
        }
        // A blocker made after the task it blocks: send the relation now.
        let _ = self.resend(&mut s, &mut BTreeSet::new(), Some(ids));
        s
    }

    /// Pull every issue: make a task for each one not archived and not on
    /// the board yet, and merge the linked ones. Nothing else is sent, and
    /// running it again makes nothing new.
    pub fn import(mut self) -> Summary {
        let mut s = Summary::default();
        if self.state.backoff_until_ms.is_some_and(|b| b > self.now_ms) {
            s.errors.push("rate limit backoff in effect".into());
            s.rate_limited = true;
            return s;
        }
        if self.state.bootstrapped.is_none() {
            let now = iso(self.now_ms);
            self.state.bootstrapped = Some(now.clone());
            self.state.cursor = Some(now);
        }
        let mut done = BTreeSet::new();
        let _ = self.pull(true, &mut s, &mut done);
        self.state.prune(self.now_ms);
        s
    }
}
