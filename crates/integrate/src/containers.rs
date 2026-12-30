//! Linear projects and milestones in step with the board's `project` and
//! `milestone` tasks. Each issue's place in them is `place`.
//!
//! A container is linked by its task's `external`: `linear-project:<id>`
//! or `linear-milestone:<id>`. Its `title` and `body` merge like an
//! issue's fields (same base, same echo rule). Like issues, the first look
//! only links; containers made after it cross both ways, and an import
//! brings every one in. Initiatives come over in `initiatives`.
//!
//! An issue's place is the `container` value: the project and milestone
//! its task sits under. Locally that is the task's `milestone` (when it is
//! a linked milestone) and the nearest linked project up its `parent`
//! chain, or its milestone's.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::container_fields::{fields as fields_of, local_values, to_task};
use crate::engine::{Local, LocalTask, iso, link_start, outstanding};
use crate::merge::{
    Action, Input, UNMAPPED, Values, field_hash, merge_fields, millis, next_base, seed,
};
use crate::state::SyncState;
use crate::workspace::{Container, ContainerKind, Workspace};

pub(crate) use crate::place::{by_external, find, project_above, text};
pub use crate::place::{home, patch, value};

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

/// One container pass.
pub struct Containers<'a, L: Local> {
    pub local: &'a mut L,
    pub workspace: &'a dyn Workspace,
    pub state: &'a mut SyncState,
    pub now_ms: i64,
    /// Board people to Linear user ids, for a project's lead.
    pub people: &'a std::collections::BTreeMap<String, String>,
}

impl<L: Local> std::fmt::Debug for Containers<'_, L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Containers")
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

/// Values with the unmapped ones left out, to send.
fn sendable(mut v: Values) -> Values {
    v.retain(|_, x| x.as_str() != Some(UNMAPPED));
    v
}

fn kind_of(t: &LocalTask) -> ContainerKind {
    text(t, "kind")
        .and_then(ContainerKind::of_task_kind)
        .unwrap_or(ContainerKind::Project)
}

impl<L: Local> Containers<'_, L> {
    /// A container task's values in Linear's terms.
    fn values_of(&self, tasks: &[LocalTask], t: &LocalTask) -> Values {
        let kind = kind_of(t);
        let project = match kind {
            ContainerKind::Milestone => project_above(tasks, text(t, "parent")),
            ContainerKind::Project => None,
        };
        local_values(t, kind, project, self.people)
    }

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
                        self.settle(&tasks, t, &c.values);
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
    fn settle(&mut self, tasks: &[LocalTask], t: &LocalTask, remote: &Values) {
        let local = self.values_of(tasks, t);
        let base = next_base(
            fields_of(kind_of(t)),
            &local,
            remote,
            None,
            &BTreeSet::new(),
        );
        self.state.container_bases.insert(t.id.clone(), base);
        self.state.pushed.insert(t.id.clone(), t.updated.clone());
    }

    fn merge(&mut self, t: &LocalTask, c: &Container, s: &mut ContainerSummary) {
        let Some(tasks) = self.tasks(s) else {
            return;
        };
        let fields = fields_of(c.kind);
        let local = self.values_of(&tasks, t);
        let base = self
            .state
            .container_bases
            .get(&t.id)
            .map(|b| seed(b, fields, &local, &c.values));
        // A status or lead set on the board does not touch the task's
        // `updated`, so a value the base does not have counts as a change.
        let moved = base.as_ref().is_some_and(|b| {
            fields
                .iter()
                .any(|f| b.local.get(*f) != Some(&field_hash(local.get(*f))))
        });
        let dirty = outstanding(&t.updated, self.state.pushed.get(&t.id));
        if self.state.is_echo(&c.id, &c.updated_at) && !dirty && !moved {
            return;
        }
        let decisions = merge_fields(&Input {
            fields,
            local: &local,
            remote: &c.values,
            base: base.as_ref(),
            local_updated: &t.updated,
            remote_updated: &c.updated_at,
            local_dirty: dirty,
            unseen: !self.state.pushed.contains_key(&t.id),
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
                    let value = c.values.get(&d.field).unwrap_or(&Value::Null);
                    let project = |id: &str| {
                        by_external(&tasks, ContainerKind::Project, id).map(|p| p.id.clone())
                    };
                    if let Some((k, v)) = to_task(&d.field, value, project, self.people) {
                        patch.insert(k, v);
                    }
                }
                Action::Push => {
                    if let Some(v) = local.get(&d.field).filter(|v| v.as_str() != Some(UNMAPPED)) {
                        push.insert(d.field.clone(), v.clone());
                    }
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
        if let Some(all) = self.tasks(s)
            && let Some(now) = find(&all, &t.id).cloned()
        {
            let base = next_base(
                fields,
                &self.values_of(&all, &now),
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
        let mut fields = Values::new();
        let project =
            |id: &str| by_external(tasks, ContainerKind::Project, id).map(|p| p.id.clone());
        for (field, value) in &c.values {
            if let Some((k, v)) = to_task(field, value, project, self.people) {
                fields.insert(k, v);
            }
        }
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
                if let Some(all) = self.tasks(s)
                    && let Some(t) = find(&all, &id).cloned()
                {
                    self.settle(&all, &t, &c.values);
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
            .create_container(
                kind,
                project.as_deref(),
                &sendable(self.values_of(tasks, t)),
            )
            .map_err(|e| format!("create {}: {e}", t.id))?;
        self.state
            .record_echo(&made.id, &made.updated_at, self.now_ms);
        let mut link = Values::new();
        link.insert("external".into(), Value::from(kind.external(&made.id)));
        self.local.set(&t.id, link)?;
        s.created_remote += 1;
        if let Some(all) = self.tasks(s)
            && let Some(now) = find(&all, &t.id).cloned()
        {
            self.settle(&all, &now, &made.values);
        }
        Ok(())
    }
}
