//! Linear projects and milestones in step with the board's `project` and
//! `milestone` tasks, and each issue's place in them.
//!
//! A container is linked by its task's `external`: `linear-project:<id>`
//! or `linear-milestone:<id>`. Its `title` and `body` merge like an
//! issue's fields (same base, same echo rule). Like issues, the first look
//! only links; containers made after it cross both ways, and an import
//! brings every one in. Initiatives are not synced.
//!
//! An issue's place is the `container` value: the project and milestone
//! its task sits under. Locally that is the task's `milestone` (when it is
//! a linked milestone) and the nearest linked project up its `parent`
//! chain, or its milestone's.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{Halt, Local, LocalTask, Pass, Summary, iso, link_start, outstanding};
use crate::map::to_remote;
use crate::merge::{Action, Input, Values, merge_fields, millis, next_base};
use crate::state::SyncState;
use crate::tracker::Tracker;
use crate::workspace::{Container, ContainerKind, Workspace};

const FIELDS: &[&str] = &["title", "body"];
/// How far up a parent chain to look.
const DEPTH: usize = 32;

/// What a container pass did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContainerSummary {
    pub baseline: bool,
    pub pulled: usize,
    pub pushed: usize,
    pub created_local: usize,
    pub created_remote: usize,
    pub errors: Vec<String>,
}

fn find<'t>(tasks: &'t [LocalTask], id: &str) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| t.id == id)
}

fn text<'a>(t: &'a LocalTask, field: &str) -> Option<&'a str> {
    t.fields.get(field).and_then(Value::as_str)
}

/// The Linear id a task is linked to as a container of `kind`.
fn linked_as(t: &LocalTask, kind: ContainerKind) -> Option<&str> {
    text(t, "external")?.strip_prefix(&format!("linear-{}:", kind.task_kind()))
}

fn by_external<'t>(tasks: &'t [LocalTask], kind: ContainerKind, id: &str) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| linked_as(t, kind) == Some(id))
}

/// The nearest linked project at or above `start`.
fn project_above(tasks: &[LocalTask], start: Option<&str>) -> Option<String> {
    let mut at = start.map(str::to_owned);
    for _ in 0..DEPTH {
        let t = find(tasks, at.as_deref()?)?;
        if let Some(p) = linked_as(t, ContainerKind::Project) {
            return Some(p.to_owned());
        }
        at = text(t, "parent").map(str::to_owned);
    }
    None
}

/// The nearest linked milestone task at or above `start`, stopping at a
/// project.
fn milestone_above<'t>(tasks: &'t [LocalTask], start: Option<&str>) -> Option<&'t LocalTask> {
    let mut at = start.map(str::to_owned);
    for _ in 0..DEPTH {
        let t = find(tasks, at.as_deref()?)?;
        if linked_as(t, ContainerKind::Milestone).is_some() {
            return Some(t);
        }
        if linked_as(t, ContainerKind::Project).is_some() {
            return None;
        }
        at = text(t, "parent").map(str::to_owned);
    }
    None
}

/// The milestone task that places a task: its `milestone` when that is a
/// linked milestone, else the nearest one up its parent chain (an issue
/// under a milestone task, or a sub-issue under that issue).
fn milestone_of<'t>(tasks: &'t [LocalTask], task: &LocalTask) -> Option<&'t LocalTask> {
    text(task, "milestone")
        .and_then(|m| find(tasks, m))
        .filter(|m| linked_as(m, ContainerKind::Milestone).is_some())
        .or_else(|| milestone_above(tasks, text(task, "parent")))
}

/// The task's place, as `{project, milestone}` Linear ids. A linked
/// milestone decides the project (Linear keeps a milestone in one);
/// otherwise the nearest linked project up the parent chain does.
pub fn value(tasks: &[LocalTask], task: &LocalTask) -> Value {
    let milestone_task = milestone_of(tasks, task);
    let milestone = milestone_task.and_then(|m| linked_as(m, ContainerKind::Milestone));
    let project = match milestone_task {
        Some(m) => project_above(tasks, text(m, "parent")),
        None => project_above(tasks, text(task, "parent")),
    };
    json!({ "project": project, "milestone": milestone })
}

/// The board task for a place: its milestone's, else its project's.
pub fn home(tasks: &[LocalTask], remote: Option<&Value>) -> Option<String> {
    let remote = remote?;
    remote["milestone"]
        .as_str()
        .and_then(|id| by_external(tasks, ContainerKind::Milestone, id))
        .or_else(|| {
            remote["project"]
                .as_str()
                .and_then(|id| by_external(tasks, ContainerKind::Project, id))
        })
        .map(|t| t.id.clone())
}

/// What to set on a task (`milestone`, `parent`) for the place Linear
/// gives its issue. A project or milestone the board has no task for is
/// `Err`, reported as unmapped. A parent that is an issue's task, or a
/// container only the board has, is never replaced; with a milestone the
/// parent is left alone, since the milestone decides the project.
pub fn patch(
    tasks: &[LocalTask],
    current: Option<&LocalTask>,
    remote: &Value,
) -> Result<Values, String> {
    let mut out = Values::new();
    let now = |field: &str| current.and_then(|t| text(t, field)).map(str::to_owned);
    let linked_container = |id: Option<&String>| {
        id.and_then(|i| find(tasks, i)).is_some_and(|t| {
            linked_as(t, ContainerKind::Project).is_some()
                || linked_as(t, ContainerKind::Milestone).is_some()
        })
    };
    if let Some(id) = remote["milestone"].as_str() {
        let t = by_external(tasks, ContainerKind::Milestone, id).ok_or_else(|| id.to_owned())?;
        let placed = current
            .and_then(|c| milestone_of(tasks, c))
            .is_some_and(|m| m.id == t.id);
        if !placed && now("milestone").as_deref() != Some(t.id.as_str()) {
            out.insert("milestone".into(), Value::from(t.id.as_str()));
        }
        return Ok(out);
    }
    if linked_container(now("milestone").as_ref()) {
        out.insert("milestone".into(), Value::Null);
    }
    let parent = now("parent");
    let free = parent.is_none() || linked_container(parent.as_ref());
    // A task whose parent is a milestone task leaves it for the project.
    let under_milestone = parent
        .as_deref()
        .and_then(|p| find(tasks, p))
        .is_some_and(|p| linked_as(p, ContainerKind::Milestone).is_some());
    match remote["project"].as_str() {
        Some(id) => {
            let p = by_external(tasks, ContainerKind::Project, id).ok_or_else(|| id.to_owned())?;
            let already = project_above(tasks, parent.as_deref()).is_some_and(|pid| pid == id);
            if free && (!already || under_milestone) {
                out.insert("parent".into(), Value::from(p.id.as_str()));
            }
        }
        None => {
            if free && parent.is_some() {
                out.insert("parent".into(), Value::Null);
            }
        }
    }
    Ok(out)
}

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// A task's values in the service's terms, its place included when
    /// the connection syncs containers.
    pub(crate) fn remote_values(
        &mut self,
        task: &LocalTask,
        s: &mut Summary,
    ) -> Result<Values, Halt> {
        let tasks = self.tasks(s)?;
        Ok(self.values_in(&tasks, task, s))
    }

    /// [`Self::remote_values`] against a board already read.
    pub(crate) fn values_in(
        &self,
        tasks: &[LocalTask],
        task: &LocalTask,
        s: &mut Summary,
    ) -> Values {
        let provider = self.tracker.provider();
        let (mut local, missing) =
            to_remote(provider, &task.id, &task.fields, self.model, self.mapping);
        s.unmapped.extend(missing);
        let fields = self.fields();
        if fields.contains(&"container") {
            local.insert("container".into(), value(tasks, task));
        }
        if fields.contains(&"parent") {
            local.extend(crate::structure::local_values(tasks, task));
        }
        local
    }
}

/// One container pass.
pub struct Containers<'a, L: Local> {
    pub local: &'a mut L,
    pub workspace: &'a dyn Workspace,
    pub state: &'a mut SyncState,
    pub now_ms: i64,
}

impl<L: Local> std::fmt::Debug for Containers<'_, L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Containers")
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

fn values_of(t: &LocalTask) -> Values {
    let mut v = Values::new();
    v.insert("title".into(), Value::from(text(t, "title").unwrap_or("")));
    v.insert(
        "body".into(),
        Value::from(text(t, "body").unwrap_or("").trim_end()),
    );
    v
}

impl<L: Local> Containers<'_, L> {
    /// Run a pass. `import` brings in every container Linear has, as on
    /// an import; otherwise the first pass only links.
    pub fn run(mut self, import: bool) -> ContainerSummary {
        let mut s = ContainerSummary::default();
        let remote = match self.workspace.containers() {
            Ok(mut r) => {
                r.sort_by_key(|c| c.kind);
                r
            }
            Err(e) => {
                s.errors.push(format!("containers: {e}"));
                return s;
            }
        };
        let Some(mut tasks) = self.tasks(&mut s) else {
            return s;
        };
        if self.state.containers_from.is_none() {
            self.state.containers_from = Some(iso(link_start(self.now_ms, &tasks)));
            if !import {
                for c in &remote {
                    if let Some(t) = by_external(&tasks, c.kind, &c.id) {
                        self.settle(t, &c.values);
                    }
                }
                s.baseline = true;
                return s;
            }
        }
        let from = self
            .state
            .containers_from
            .as_deref()
            .and_then(millis)
            .unwrap_or(i64::MAX);
        for c in &remote {
            match by_external(&tasks, c.kind, &c.id).cloned() {
                Some(t) => self.merge(&t, c, &mut s),
                None if c.archived => {}
                None if !import && millis(&c.updated_at).unwrap_or(0) < from => {}
                None => {
                    self.create_local(&tasks, c, &mut s);
                    let Some(again) = self.tasks(&mut s) else {
                        return s;
                    };
                    tasks = again;
                }
            }
        }
        if import {
            // An import sends nothing.
            return s;
        }
        let fresh: Vec<LocalTask> = tasks
            .iter()
            .filter(|t| {
                text(t, "external").is_none()
                    && t.fields.get("derivedFrom").is_none_or(Value::is_null)
                    && text(t, "kind")
                        .and_then(ContainerKind::of_task_kind)
                        .is_some()
                    && text(t, "created")
                        .and_then(millis)
                        .is_some_and(|c| c >= from)
            })
            .cloned()
            .collect();
        let mut sorted = fresh;
        sorted.sort_by_key(|t| text(t, "kind") == Some("milestone"));
        for t in sorted {
            let Some(all) = self.tasks(&mut s) else {
                return s;
            };
            if let Err(e) = self.create_remote(&all, &t, &mut s) {
                s.errors.push(e);
            }
        }
        s
    }

    fn tasks(&mut self, s: &mut ContainerSummary) -> Option<Vec<LocalTask>> {
        self.local.tasks().map_err(|e| s.errors.push(e)).ok()
    }

    /// Record both sides as they stand now as the merge base.
    fn settle(&mut self, t: &LocalTask, remote: &Values) {
        let base = next_base(FIELDS, &values_of(t), remote, None, &BTreeSet::new());
        self.state.container_bases.insert(t.id.clone(), base);
        self.state.pushed.insert(t.id.clone(), t.updated.clone());
    }

    fn merge(&mut self, t: &LocalTask, c: &Container, s: &mut ContainerSummary) {
        let dirty = outstanding(&t.updated, self.state.pushed.get(&t.id));
        if self.state.is_echo(&c.id, &c.updated_at) && !dirty {
            return;
        }
        let local = values_of(t);
        let base = self.state.container_bases.get(&t.id).cloned();
        let decisions = merge_fields(&Input {
            fields: FIELDS,
            local: &local,
            remote: &c.values,
            base: base.as_ref(),
            local_updated: &t.updated,
            remote_updated: &c.updated_at,
            local_dirty: dirty,
            pull_only: BTreeSet::new(),
            unknown: BTreeSet::new(),
            refresh: BTreeSet::new(),
            no_base_push: None,
        });
        let mut patch = Values::new();
        let mut push = Values::new();
        for d in decisions {
            match d.action {
                Action::Pull => {
                    patch.insert(d.field.clone(), c.values[&d.field].clone());
                }
                Action::Push => {
                    push.insert(d.field.clone(), local[&d.field].clone());
                }
                Action::Rebase => {}
            }
        }
        if !patch.is_empty() {
            match self.local.set(&t.id, patch) {
                Ok(()) => s.pulled += 1,
                Err(e) => s.errors.push(e),
            }
        }
        self.state.record_echo(&c.id, &c.updated_at, self.now_ms);
        let mut remote_after = c.values.clone();
        if !push.is_empty() {
            match self.workspace.update_container(c.kind, &c.id, &push) {
                Ok(made) => {
                    self.state
                        .record_echo(&made.id, &made.updated_at, self.now_ms);
                    remote_after = made.values;
                    s.pushed += 1;
                }
                Err(e) => {
                    s.errors.push(format!("push {}: {e}", t.id));
                    return;
                }
            }
        }
        if let Some(now) = self.tasks(s).and_then(|all| find(&all, &t.id).cloned()) {
            let base = next_base(
                FIELDS,
                &values_of(&now),
                &remote_after,
                base.as_ref(),
                &BTreeSet::new(),
            );
            self.state.container_bases.insert(now.id.clone(), base);
            self.state.pushed.insert(now.id, now.updated);
        }
    }

    fn create_local(&mut self, tasks: &[LocalTask], c: &Container, s: &mut ContainerSummary) {
        if self
            .local
            .linked_elsewhere(&c.kind.external(&c.id))
            .is_some()
        {
            return;
        }
        let mut fields = c.values.clone();
        fields.insert("kind".into(), Value::from(c.kind.task_kind()));
        fields.insert("external".into(), Value::from(c.kind.external(&c.id)));
        if let Some(p) = c
            .project
            .as_deref()
            .and_then(|p| by_external(tasks, ContainerKind::Project, p))
        {
            fields.insert("parent".into(), Value::from(p.id.as_str()));
        }
        match self.local.create(fields) {
            Ok(id) => {
                s.created_local += 1;
                if let Some(t) = self.tasks(s).and_then(|all| find(&all, &id).cloned()) {
                    self.settle(&t, &c.values);
                }
            }
            Err(e) => s.errors.push(e),
        }
    }

    /// Make the Linear container for a board one. A milestone needs a
    /// linked project above it.
    pub fn create_remote(
        &mut self,
        tasks: &[LocalTask],
        t: &LocalTask,
        s: &mut ContainerSummary,
    ) -> Result<(), String> {
        let kind = text(t, "kind")
            .and_then(ContainerKind::of_task_kind)
            .ok_or_else(|| format!("{}: only projects and milestones go to Linear", t.id))?;
        let project = match kind {
            ContainerKind::Project => None,
            ContainerKind::Milestone => {
                Some(project_above(tasks, text(t, "parent")).ok_or_else(|| {
                    format!(
                        "{}: a milestone needs a Linear project above it; left on the board",
                        t.id
                    )
                })?)
            }
        };
        let made = self
            .workspace
            .create_container(kind, project.as_deref(), &values_of(t))
            .map_err(|e| format!("create {}: {e}", t.id))?;
        self.state
            .record_echo(&made.id, &made.updated_at, self.now_ms);
        let mut link = Values::new();
        link.insert("external".into(), Value::from(kind.external(&made.id)));
        self.local.set(&t.id, link)?;
        s.created_remote += 1;
        if let Some(now) = self.tasks(s).and_then(|all| find(&all, &t.id).cloned()) {
            self.settle(&now, &made.values);
        }
        Ok(())
    }
}
