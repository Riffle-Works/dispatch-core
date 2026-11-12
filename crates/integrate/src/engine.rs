//! One sync pass: pull what changed on the service, push what changed on
//! the board, create on either side, and carry comments across.
//!
//! The board is behind [`Local`] and the service behind
//! [`Tracker`](crate::tracker::Tracker), so a pass runs in tests with
//! neither. Ported from the old daemon's `sync.ts` and `reconcile.ts`.

use std::collections::BTreeSet;

use home::model::StatusModel;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::map::{Mapping, Unmapped, to_local, to_remote};
use crate::merge::{UNMAPPED, Values, millis, next_base};
use crate::state::{Conflict, SyncState};
use crate::tracker::{ErrorKind, Issue, Tracker, TrackerError};

/// A task as the sync sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalTask {
    pub id: String,
    pub fields: Values,
    /// RFC 3339, the task's `updated`.
    pub updated: String,
    pub comments: Vec<LocalComment>,
}

/// A comment on a task: its record key, text, and the remote comment it
/// came from, if it came from one.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalComment {
    pub key: String,
    pub text: String,
    /// Who wrote it on the service, for a comment that came from there.
    pub author: Option<String>,
    pub external: Option<String>,
}

/// A comment arriving from the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// The service's word: `linear` or `github`.
    pub source: String,
    /// The remote comment's id, as `<source>-comment:<id>`.
    pub external: String,
    /// Who wrote it there, as the service names them.
    pub author: String,
    pub body: String,
}

/// The board, as the sync changes it.
pub trait Local {
    fn tasks(&mut self) -> Result<Vec<LocalTask>, String>;
    fn create(&mut self, fields: Values) -> Result<String, String>;
    fn set(&mut self, id: &str, fields: Values) -> Result<(), String>;
    /// Add a comment that came from the service. Its author and body stay
    /// apart and it is marked as outside text, so nothing reads it as said
    /// by someone on the board.
    fn comment(&mut self, id: &str, comment: &Incoming) -> Result<(), String>;
    /// A line on the task's history (a conflict, say).
    fn note(&mut self, id: &str, text: &str) -> Result<(), String>;
}

/// What a pass did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// The first pass: the link is made and nothing is copied.
    pub baseline: bool,
    pub pulled: usize,
    pub pushed: usize,
    pub created_local: usize,
    pub created_remote: usize,
    pub comments_pulled: usize,
    pub comments_pushed: usize,
    pub conflicts: Vec<Conflict>,
    pub unmapped: Vec<Unmapped>,
    pub errors: Vec<String>,
    pub rate_limited: bool,
}

/// Stops a pass (a rate limit).
pub(crate) struct Halt;

/// An RFC 3339 time for `ms`.
pub fn iso(ms: i64) -> String {
    let nanos = i128::from(ms) * 1_000_000;
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

/// The task changed since the sync accounted for it.
pub(crate) fn outstanding(updated: &str, pushed: Option<&String>) -> bool {
    match pushed {
        None => true,
        Some(p) => match (millis(updated), millis(p)) {
            (Some(u), Some(p)) => u > p,
            _ => false,
        },
    }
}

/// What a sync works with.
pub struct Pass<'a, L: Local, T: Tracker + ?Sized> {
    pub local: &'a mut L,
    pub tracker: &'a T,
    pub model: &'a StatusModel,
    pub mapping: &'a Mapping,
    pub state: &'a mut SyncState,
    pub now_ms: i64,
}

impl<L: Local, T: Tracker + ?Sized> std::fmt::Debug for Pass<'_, L, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pass")
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Run one pass. `import` copies every issue on a first pass instead of
    /// only making the link.
    pub fn run(mut self, import: bool) -> Summary {
        let mut s = Summary::default();
        if self.state.backoff_until_ms.is_some_and(|b| b > self.now_ms) {
            s.errors.push("rate limit backoff in effect".into());
            s.rate_limited = true;
            return s;
        }
        if self.state.bootstrapped.is_none() {
            if !import {
                self.baseline(&mut s);
                return s;
            }
            self.state.bootstrapped = Some(iso(self.now_ms));
        }
        let mut done = BTreeSet::new();
        let _ = self
            .pull(import, &mut s, &mut done)
            .and_then(|()| self.push(&mut s, &done))
            .and_then(|()| self.comments(&mut s));
        // What could not be mapped stays listed until its task is looked
        // at again, so it shows until someone maps it.
        let mut unmapped: Vec<Unmapped> = std::mem::take(&mut self.state.unmapped)
            .into_iter()
            .filter(|u| !done.contains(&u.task) && !s.unmapped.contains(u))
            .collect();
        unmapped.extend(s.unmapped.iter().cloned());
        self.state.unmapped = unmapped;
        self.state.prune(self.now_ms);
        s
    }

    fn external(&self, issue_id: &str) -> String {
        format!("{}:{issue_id}", self.tracker.provider().word())
    }

    /// The issue a task is linked to on this service.
    pub(crate) fn linked<'t>(&self, task: &'t LocalTask) -> Option<&'t str> {
        let prefix = format!("{}:", self.tracker.provider().word());
        task.fields
            .get("external")
            .and_then(Value::as_str)
            .and_then(|e| e.strip_prefix(prefix.as_str()))
            .filter(|id| self.tracker.provider().valid_id(id))
    }

    fn baseline(&mut self, s: &mut Summary) {
        match self.local.tasks() {
            Ok(tasks) => {
                for t in &tasks {
                    if self.linked(t).is_some() {
                        self.state.pushed.insert(t.id.clone(), t.updated.clone());
                    }
                }
                let now = iso(self.now_ms);
                self.state.bootstrapped = Some(now.clone());
                self.state.cursor = Some(now);
                s.baseline = true;
            }
            Err(e) => s.errors.push(e),
        }
    }

    /// Note a failed call; a rate limit stops the pass.
    pub(crate) fn failed(
        &mut self,
        s: &mut Summary,
        what: &str,
        e: &TrackerError,
    ) -> Result<(), Halt> {
        s.errors.push(format!("{what}: {e}"));
        if let ErrorKind::RateLimit { retry_after_ms } = e.kind {
            s.rate_limited = true;
            self.state.backoff_until_ms = Some(retry_after_ms.unwrap_or(self.now_ms + 60_000));
            return Err(Halt);
        }
        Ok(())
    }

    pub(crate) fn tasks(&mut self, s: &mut Summary) -> Result<Vec<LocalTask>, Halt> {
        self.local.tasks().map_err(|e| {
            s.errors.push(e);
            Halt
        })
    }

    fn pull(
        &mut self,
        import: bool,
        s: &mut Summary,
        done: &mut BTreeSet<String>,
    ) -> Result<(), Halt> {
        let since = if import {
            None
        } else {
            self.state.cursor.clone()
        };
        let mut issues = match self.tracker.changed_since(since.as_deref()) {
            Ok(i) => i,
            Err(e) => return self.failed(s, "pull", &e),
        };
        issues.sort_by_key(|i| millis(&i.updated_at).unwrap_or(0));
        let mut tasks = self.tasks(s)?;
        for issue in &issues {
            if self.state.is_echo(&issue.id, &issue.updated_at) {
                continue;
            }
            let ext = self.external(&issue.id);
            let found = tasks
                .iter()
                .find(|t| t.fields.get("external").and_then(Value::as_str) == Some(&ext))
                .cloned();
            match found {
                Some(task) => self.reconcile(&task, issue, s, done)?,
                None if !issue.archived => {
                    self.create_local(issue, s, done)?;
                    tasks = self.tasks(s)?;
                }
                None => {}
            }
        }
        if let Some(newest) = issues.last() {
            self.state.cursor = Some(newest.updated_at.clone());
        }
        Ok(())
    }

    /// A task for an issue nobody has linked yet.
    fn create_local(
        &mut self,
        issue: &Issue,
        s: &mut Summary,
        done: &mut BTreeSet<String>,
    ) -> Result<(), Halt> {
        let provider = self.tracker.provider();
        let mut fields = Values::new();
        for &field in provider.fields() {
            let Some(value) = issue.values.get(field) else {
                continue;
            };
            match to_local(provider, field, value, &fields, self.model, self.mapping) {
                Ok(Some(v)) => {
                    fields.insert(field.to_owned(), v);
                }
                Ok(None) => {}
                Err(v) => s.unmapped.push(Unmapped {
                    task: issue.key.clone(),
                    field: field.to_owned(),
                    value: v,
                    direction: "pull".into(),
                }),
            }
        }
        fields.insert("external".into(), Value::from(self.external(&issue.id)));
        let id = match self.local.create(fields) {
            Ok(id) => id,
            Err(e) => {
                s.errors.push(e);
                return Ok(());
            }
        };
        s.created_local += 1;
        let task = self.tasks(s)?.into_iter().find(|t| t.id == id);
        if let Some(task) = task {
            self.state
                .pushed
                .insert(task.id.clone(), task.updated.clone());
            self.reconcile(&task, issue, s, done)?;
        }
        Ok(())
    }

    /// Push every changed linked task against a fresh copy of its issue,
    /// and create issues for new tasks made since the link.
    fn push(&mut self, s: &mut Summary, done: &BTreeSet<String>) -> Result<(), Halt> {
        let since = self
            .state
            .bootstrapped
            .as_deref()
            .and_then(millis)
            .unwrap_or(i64::MAX);
        let mut seen = done.clone();
        for task in self.tasks(s)? {
            if seen.contains(&task.id) {
                continue;
            }
            if let Some(issue_id) = self.linked(&task).map(str::to_owned) {
                if !outstanding(&task.updated, self.state.pushed.get(&task.id)) {
                    continue;
                }
                match self.tracker.get(std::slice::from_ref(&issue_id)) {
                    Ok(found) => match found.first() {
                        Some(issue) => self.reconcile(&task, issue, s, &mut seen)?,
                        None => s
                            .errors
                            .push(format!("{}: its issue {issue_id} is gone", task.id)),
                    },
                    Err(e) => self.failed(s, &format!("fetch {issue_id}"), &e)?,
                }
                continue;
            }
            let prefix = format!("{}:", self.tracker.provider().word());
            if let Some(bad) = task
                .fields
                .get("external")
                .and_then(Value::as_str)
                .filter(|e| e.starts_with(&prefix))
            {
                // Linked, but not to an id this service could have made.
                s.errors.push(format!(
                    "{}: its link `{bad}` is not a valid issue; left alone",
                    task.id
                ));
                continue;
            }
            let derived = task.fields.get("derivedFrom").is_some_and(|v| !v.is_null());
            let container = task
                .fields
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k != "task");
            let new = task
                .fields
                .get("created")
                .and_then(Value::as_str)
                .and_then(millis)
                .is_some_and(|c| c >= since);
            if derived || container || !new {
                continue;
            }
            self.create_remote(&task, s)?;
        }
        Ok(())
    }

    fn create_remote(&mut self, task: &LocalTask, s: &mut Summary) -> Result<(), Halt> {
        let provider = self.tracker.provider();
        let (local, missing) =
            to_remote(provider, &task.id, &task.fields, self.model, self.mapping);
        s.unmapped.extend(missing);
        let send: Values = local
            .iter()
            .filter(|(_, v)| v.as_str() != Some(UNMAPPED))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let issue = match self.tracker.create(&send) {
            Ok(i) => i,
            Err(e) => return self.failed(s, &format!("create {}", task.id), &e),
        };
        self.state
            .record_echo(&issue.id, &issue.updated_at, self.now_ms);
        let mut link = Values::new();
        link.insert("external".into(), Value::from(self.external(&issue.id)));
        if let Err(e) = self.local.set(&task.id, link) {
            s.errors.push(e);
            return Ok(());
        }
        s.created_remote += 1;
        let now = self.tasks(s)?.into_iter().find(|t| t.id == task.id);
        if let Some(now) = now {
            let base = next_base(
                provider.fields(),
                &local,
                &issue.values,
                None,
                &BTreeSet::new(),
            );
            self.state.bases.insert(now.id.clone(), base);
            self.state.pushed.insert(now.id, now.updated);
        }
        Ok(())
    }
}
