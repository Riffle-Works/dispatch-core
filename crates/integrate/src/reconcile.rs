//! Merging one linked pair: decide each field, pull into the task, push to
//! the issue, and move the base.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::{Halt, Local, LocalTask, Pass, Summary, outstanding};
use crate::map::{Unmapped, to_local};
use crate::merge::{Action, Decision, Input, UNMAPPED, Values, merge_fields, next_base};
use crate::state::Conflict;
use crate::tracker::{Issue, Tracker};

/// What the decisions come to.
#[derive(Debug, Default)]
struct Plan {
    /// Task fields to set.
    patch: Values,
    /// Issue values to send.
    push: Values,
    /// Fields whose base stays, to show the same difference next time.
    keep: BTreeSet<String>,
}

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Merge one linked pair, field by field.
    pub(crate) fn reconcile(
        &mut self,
        task: &LocalTask,
        issue: &Issue,
        s: &mut Summary,
        done: &mut BTreeSet<String>,
    ) -> Result<(), Halt> {
        done.insert(task.id.clone());
        let provider = self.tracker.provider();
        let fields = self.fields();
        let local = self.remote_values(task, s)?;
        let base = self.state.bases.get(&task.id).cloned();
        let decisions = merge_fields(&Input {
            fields: &fields,
            local: &local,
            remote: &issue.values,
            base: base.as_ref(),
            local_updated: &task.updated,
            remote_updated: &issue.updated_at,
            local_dirty: outstanding(&task.updated, self.state.pushed.get(&task.id)),
            pull_only: BTreeSet::new(),
            unknown: BTreeSet::new(),
            refresh: BTreeSet::new(),
            no_base_push: Some(
                provider
                    .first_contact()
                    .iter()
                    .map(|f| (*f).to_owned())
                    .collect(),
            ),
        });
        let mut plan = self.plan(task, issue, &local, &decisions, s)?;
        if !plan.patch.is_empty() {
            match self.local.set(&task.id, std::mem::take(&mut plan.patch)) {
                Ok(()) => s.pulled += 1,
                Err(e) => s.errors.push(e),
            }
        }
        self.state
            .record_echo(&issue.id, &issue.updated_at, self.now_ms);
        let mut remote_after = issue.values.clone();
        let mut push_failed = false;
        if !plan.push.is_empty() {
            match self.update_issue(task, &issue.id, &plan.push, s) {
                Ok(updated) => {
                    remote_after = updated.values;
                    s.pushed += 1;
                }
                Err(e) => {
                    push_failed = true;
                    plan.keep.extend(plan.push.keys().cloned());
                    self.failed(s, &format!("push {}", task.id), &e)?;
                }
            }
        }
        let now = self.tasks(s)?.into_iter().find(|t| t.id == task.id);
        if let Some(now) = now {
            let mut quiet = Summary::default();
            let local_after = self.remote_values(&now, &mut quiet)?;
            let next = next_base(
                &fields,
                &local_after,
                &remote_after,
                base.as_ref(),
                &plan.keep,
            );
            self.state.bases.insert(now.id.clone(), next);
            if !push_failed {
                self.state.pushed.insert(now.id, now.updated);
            }
        }
        Ok(())
    }

    /// Turn decisions into a plan, noting conflicts and what cannot be
    /// mapped.
    fn plan(
        &mut self,
        task: &LocalTask,
        issue: &Issue,
        local: &Values,
        decisions: &[Decision],
        s: &mut Summary,
    ) -> Result<Plan, Halt> {
        let provider = self.tracker.provider();
        let mut plan = Plan::default();
        for d in decisions {
            match d.action {
                Action::Pull => {
                    let value = issue.values.get(&d.field).unwrap_or(&Value::Null);
                    let mapped = if d.field == "container" {
                        let tasks = self.tasks(s)?;
                        crate::containers::patch(&tasks, Some(task), value).map(|p| {
                            plan.patch.extend(p);
                            None
                        })
                    } else {
                        to_local(
                            provider,
                            &d.field,
                            value,
                            &task.fields,
                            self.model,
                            self.mapping,
                        )
                    };
                    match mapped {
                        Ok(Some(v)) => {
                            plan.patch.insert(d.field.clone(), v);
                        }
                        Ok(None) => {}
                        Err(v) => {
                            plan.keep.insert(d.field.clone());
                            s.unmapped.push(Unmapped {
                                task: task.id.clone(),
                                field: d.field.clone(),
                                value: v,
                                direction: "pull".into(),
                            });
                        }
                    }
                }
                Action::Push => {
                    if let Some(v) = local.get(&d.field).filter(|v| v.as_str() != Some(UNMAPPED)) {
                        plan.push.insert(d.field.clone(), v.clone());
                    }
                }
                Action::Rebase => {}
            }
            if d.conflict {
                let (kept, side) = if d.action == Action::Push {
                    ("local", "Dispatch")
                } else {
                    ("remote", provider.word())
                };
                let note = format!("Sync conflict: {} kept the {side} edit.", d.field);
                if let Err(e) = self.local.note(&task.id, &note) {
                    s.errors.push(e);
                }
                let conflict = Conflict {
                    task: task.id.clone(),
                    field: d.field.clone(),
                    kept: kept.into(),
                    at_ms: self.now_ms,
                };
                s.conflicts.push(conflict.clone());
                self.state.record_conflict(conflict);
            }
        }
        Ok(plan)
    }
}
