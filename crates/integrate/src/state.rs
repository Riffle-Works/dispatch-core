//! What a sync remembers between passes, per project and service. It is
//! this machine's bookkeeping (the syncing core's), never the line's.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::map::Unmapped;
use crate::merge::Base;

/// An echo is remembered this long: a record we wrote coming back.
pub const ECHO_TTL_MS: i64 = 60 * 60 * 1000;
const ECHOES_KEPT: usize = 2000;
const CONFLICTS_KEPT: usize = 50;

/// A record this sync wrote, by id and the exact update time it got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Echo {
    pub id: String,
    pub updated_at: String,
    pub at_ms: i64,
}

/// A field both sides changed, and which edit was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub task: String,
    pub field: String,
    /// `local` or `remote`.
    pub kept: String,
    pub at_ms: i64,
}

/// Missing fields read as empty, so state written by an older build loads.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncState {
    /// When the link was made: tasks older than this are not created on
    /// the service unless asked.
    pub bootstrapped: Option<String>,
    /// The newest update time pulled.
    pub cursor: Option<String>,
    /// Per task, the merge base.
    pub bases: BTreeMap<String, Base>,
    /// Per task, the `updated` time the sync last accounted for.
    pub pushed: BTreeMap<String, String>,
    pub echoes: Vec<Echo>,
    /// Remote comment id → the local record it is (`<task>/<seq>`).
    pub comments: BTreeMap<String, String>,
    /// Tasks whose comments were already there when the sync first looked:
    /// those were marked seen, never copied.
    #[serde(default)]
    pub comment_tasks: std::collections::BTreeSet<String>,
    /// The newest comment time read, for a service that reads a team's
    /// comments at once.
    pub comments_cursor: Option<String>,
    /// Local comment keys that predate the link and are never posted.
    #[serde(default)]
    pub held_comments: std::collections::BTreeSet<String>,
    /// No calls before this time (a rate limit).
    pub backoff_until_ms: Option<i64>,
    /// The latest conflicts, newest last.
    pub conflicts: Vec<Conflict>,
    /// What the last pass could not map.
    pub unmapped: Vec<Unmapped>,
    /// When projects and milestones were first looked at: containers made
    /// after it cross; older ones only with an import or an export.
    pub containers_from: Option<String>,
    /// Per container task, the merge base of its title and body.
    pub container_bases: BTreeMap<String, Base>,
    /// Linear's initiatives as last seen, by Linear id: what a later pass
    /// compares with, so only what changed there is brought over.
    pub initiatives: BTreeMap<String, crate::linear::export::Initiative>,
    /// When they were last read.
    pub initiatives_at_ms: Option<i64>,
}

impl SyncState {
    pub fn record_echo(&mut self, id: &str, updated_at: &str, now: i64) {
        self.echoes.push(Echo {
            id: id.to_owned(),
            updated_at: updated_at.to_owned(),
            at_ms: now,
        });
    }

    pub fn is_echo(&self, id: &str, updated_at: &str) -> bool {
        self.echoes
            .iter()
            .any(|e| e.id == id && e.updated_at == updated_at)
    }

    pub fn record_conflict(&mut self, conflict: Conflict) {
        self.conflicts.push(conflict);
        let over = self.conflicts.len().saturating_sub(CONFLICTS_KEPT);
        self.conflicts.drain(..over);
    }

    /// Forget echoes older than the TTL, keeping at most 2,000.
    pub fn prune(&mut self, now: i64) {
        self.echoes.retain(|e| now - e.at_ms < ECHO_TTL_MS);
        let over = self.echoes.len().saturating_sub(ECHOES_KEPT);
        self.echoes.drain(..over);
    }
}
