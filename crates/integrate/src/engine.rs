//! One sync pass: pull what changed on the service, push what changed on
//! the board, create on either side, and carry comments across.
//!
//! The board is behind [`Local`] and the service behind
//! [`Tracker`](crate::tracker::Tracker), so a pass runs in tests with
//! neither. Ported from the old daemon's `sync.ts` and `reconcile.ts`.

use std::collections::{BTreeMap, BTreeSet};

use home::model::StatusModel;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::map::{Mapping, Unmapped, to_local};
use crate::merge::{Values, millis};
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
    /// Who last set each field (`human:wyat`, `agent:dispatch-sync`), so
    /// a person's own edits can go out as them.
    pub authors: BTreeMap<String, String>,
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
    /// One task, as [`Local::tasks`] has it. Override it: the default
    /// reads them all.
    fn task(&mut self, id: &str) -> Result<Option<LocalTask>, String> {
        Ok(self.tasks()?.into_iter().find(|t| t.id == id))
    }
    fn create(&mut self, fields: Values) -> Result<String, String>;
    fn set(&mut self, id: &str, fields: Values) -> Result<(), String>;
    /// Add a comment that came from the service. Its author and body stay
    /// apart and it is marked as outside text, so nothing reads it as said
    /// by someone on the board.
    fn comment(&mut self, id: &str, comment: &Incoming) -> Result<(), String>;
    /// A line on the task's history (a conflict, say).
    fn note(&mut self, id: &str, text: &str) -> Result<(), String>;
    /// The other project on this core whose task already links `external`,
    /// so two projects on one team never both copy an issue.
    fn linked_elsewhere(&mut self, _external: &str) -> Option<String> {
        None
    }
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
    /// Issues that changed on the service and were pulled, or whose new
    /// comments were: by their stable id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// Writes made with the signed-in person's own token.
    #[serde(default)]
    pub as_person: usize,
    /// Labels the service lacked and the sync made there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_labels: Vec<String>,
    /// Linear projects and milestones, when the connection syncs them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containers: Option<crate::containers::ContainerSummary>,
}

/// A signed-in person's own token, and the board actor that is them: the
/// fields they set last are sent with it, so the service shows the edit
/// as theirs and not the app's.
#[derive(Clone, Copy)]
pub struct Acting<'a> {
    pub actor: &'a str,
    pub tracker: &'a dyn Tracker,
}

impl std::fmt::Debug for Acting<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Acting")
            .field("actor", &self.actor)
            .finish_non_exhaustive()
    }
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

/// When a link starts: now, or just after the newest task already on the
/// board, so a task made in the link's own millisecond is not taken for one
/// made since.
pub(crate) fn link_start(now_ms: i64, tasks: &[LocalTask]) -> i64 {
    tasks
        .iter()
        .filter_map(|t| {
            t.fields
                .get("created")
                .and_then(Value::as_str)
                .and_then(millis)
        })
        .map(|created| created + 1)
        .fold(now_ms, i64::max)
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
    /// The signed-in person, if any.
    pub person: Option<Acting<'a>>,
}

impl<L: Local, T: Tracker + ?Sized> std::fmt::Debug for Pass<'_, L, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pass")
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

/// What makes a Linear key or link find its task, as an import sets it:
/// the issue's number (the board gives another when a task has it), its
/// key, which the project's own may differ from, and its page.
fn linear_key(issue: &Issue) -> Values {
    let mut out = Values::new();
    let number = issue.key.rsplit_once('-').map(|(_, n)| n.parse::<u64>());
    if let Some(Ok(number)) = number {
        out.insert("number".into(), Value::from(number));
        out.insert("movedFrom".into(), serde_json::json!([issue.key]));
    }
    if issue.url.starts_with("https://") {
        let title = format!("Linear {}", issue.key);
        let link = serde_json::json!([{ "url": issue.url, "title": title }]);
        out.insert("links".into(), link);
    }
    out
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

    /// The fields this pass syncs: the service's, and on Linear the
    /// issue's project and milestone when the connection syncs containers.
    pub(crate) fn fields(&self) -> Vec<&'static str> {
        let provider = self.tracker.provider();
        let mut fields = provider.fields().to_vec();
        if self.mapping.containers && provider == crate::tracker::Provider::Linear {
            fields.push("container");
        }
        fields
    }

    pub(crate) fn external(&self, issue_id: &str) -> String {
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

    pub(crate) fn baseline(&mut self, s: &mut Summary) {
        match self.local.tasks() {
            Ok(tasks) => {
                for t in &tasks {
                    if self.linked(t).is_some() {
                        self.state.pushed.insert(t.id.clone(), t.updated.clone());
                    }
                }
                self.state.bootstrapped = Some(iso(link_start(self.now_ms, &tasks)));
                self.state.cursor = Some(iso(self.now_ms));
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

    pub(crate) fn task(&mut self, id: &str, s: &mut Summary) -> Result<Option<LocalTask>, Halt> {
        self.local.task(id).map_err(|e| {
            s.errors.push(e);
            Halt
        })
    }

    pub(crate) fn tasks(&mut self, s: &mut Summary) -> Result<Vec<LocalTask>, Halt> {
        self.local.tasks().map_err(|e| {
            s.errors.push(e);
            Halt
        })
    }

    pub(crate) fn pull(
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
        let tasks = self.tasks(s)?;
        let here = if import {
            BTreeSet::new()
        } else {
            self.archived_here(&tasks)
        };
        // Each task by the issue it links, looked up once per issue.
        let mut linked: BTreeMap<String, LocalTask> = BTreeMap::new();
        for t in tasks {
            if let Some(ext) = t.fields.get("external").and_then(Value::as_str) {
                linked.entry(ext.to_owned()).or_insert(t);
            }
        }
        match self.unarchived(&here, &issues) {
            Ok(i) => issues.extend(i),
            Err(e) => return self.failed(s, "pull", &e),
        }
        // Not echoes, whatever their time: unarchived on the service.
        let woke: BTreeSet<String> = issues
            .iter()
            .filter(|i| !i.archived && here.contains(&i.id))
            .map(|i| i.id.clone())
            .collect();
        issues.sort_by_key(|i| millis(&i.updated_at).unwrap_or(0));
        // Every new task is made before any pair merges, so a sub-issue or
        // a relation finds the task of an issue later in the list.
        let mut pairs: Vec<(&Issue, LocalTask)> = Vec::new();
        for issue in &issues {
            if !woke.contains(&issue.id) && self.state.is_echo(&issue.id, &issue.updated_at) {
                continue;
            }
            let ext = self.external(&issue.id);
            let found = linked.get(&ext).cloned();
            match found {
                Some(task) => pairs.push((issue, task)),
                None if !issue.archived => {
                    if let Some(project) = self.local.linked_elsewhere(&ext) {
                        s.unmapped.push(Unmapped {
                            task: issue.key.clone(),
                            field: "project".into(),
                            value: format!("already linked in {project}"),
                            direction: "pull".into(),
                        });
                        continue;
                    }
                    if let Some(id) = self.create_local(issue, s)? {
                        if let Some(task) = self.task(&id, s)? {
                            linked.insert(ext, task.clone());
                            pairs.push((issue, task));
                        }
                        if !s.changed.contains(&issue.id) {
                            s.changed.push(issue.id.clone());
                        }
                    }
                }
                None => {}
            }
        }
        // The board read once for every pair; each keeps its own task fresh.
        let mut board = if pairs.is_empty() {
            Vec::new()
        } else {
            self.tasks(s)?
        };
        for (issue, task) in pairs {
            let before = s.pulled;
            let dirty = outstanding(&task.updated, self.state.pushed.get(&task.id));
            let task = self.task(&task.id, s)?.unwrap_or(task);
            self.reconcile(&mut board, (&task, dirty), issue, s, done)?;
            if s.pulled > before && !s.changed.contains(&issue.id) {
                s.changed.push(issue.id.clone());
            }
        }
        if let Some(newest) = issues.last() {
            self.state.cursor = Some(newest.updated_at.clone());
        }
        Ok(())
    }

    /// A task for an issue nobody has linked yet: its id, once made. Its
    /// structure comes when the pair merges, after every new task is made.
    fn create_local(&mut self, issue: &Issue, s: &mut Summary) -> Result<Option<String>, Halt> {
        let provider = self.tracker.provider();
        let mut fields = Values::new();
        for field in self.fields() {
            if crate::structure::FIELDS.contains(&field) || field == "archived" {
                continue;
            }
            let Some(value) = issue.values.get(field) else {
                continue;
            };
            let mapped = if field == "container" {
                let tasks = self.tasks(s)?;
                crate::containers::patch(&tasks, None, value).map(|p| {
                    fields.extend(p);
                    None
                })
            } else {
                to_local(provider, field, value, &fields, self.model, self.mapping)
            };
            match mapped {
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
        if provider == crate::tracker::Provider::Linear {
            fields.extend(linear_key(issue));
        }
        let id = match self.local.create(fields) {
            Ok(id) => id,
            Err(e) => {
                s.errors.push(e);
                return Ok(None);
            }
        };
        s.created_local += 1;
        let task = self.task(&id, s)?;
        if let Some(task) = task {
            self.state.pushed.insert(task.id.clone(), task.updated);
        }
        Ok(Some(id))
    }
}
