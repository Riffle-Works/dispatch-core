//! Merging one linked pair: decide each field, pull into the task, push to
//! the issue, and move the base.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::{Halt, Local, LocalTask, Pass, Summary};
use crate::map::{Unmapped, same_status, same_type, to_local};
use crate::merge::{Action, Decision, Input, UNMAPPED, Values, merge_fields, next_base, seed};
use crate::state::Conflict;
use crate::structure;
use crate::tracker::{Issue, Provider, Tracker};

/// Linear fields synced since bases were first made.
const ADDED: &[&str] = &[
    "parent",
    "blockedBy",
    "relatedTo",
    "duplicateOf",
    "estimate",
    "dueDate",
    "cycle",
    "archived",
];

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
    /// Merge one linked pair, field by field. `board` is every task as
    /// the pass last read it: the pair's own task is kept fresh in it, so
    /// a pass reads the whole board once, not once per issue. `dirty` says
    /// the task was edited since the sync last accounted for it, as it stood
    /// when the pass began: linking another task may have touched it since,
    /// and the pass's own writes are no edit.
    pub(crate) fn reconcile(
        &mut self,
        board: &mut Vec<LocalTask>,
        (task, dirty): (&LocalTask, bool),
        issue: &Issue,
        s: &mut Summary,
        done: &mut BTreeSet<String>,
    ) -> Result<(), Halt> {
        done.insert(task.id.clone());
        fresh_in(board, task.clone());
        let provider = self.tracker.provider();
        let fields = self.fields();
        let tasks: &[LocalTask] = board;
        let mut local = self.values_in(tasks, task, s);
        let remote = structure::known(tasks, &issue.values);
        let word = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_owned();
        let (status, state) = (word(task.fields.get("status")), word(remote.get("status")));
        if provider == Provider::Linear && same_status(self.mapping, self.model, &status, &state) {
            local.insert("status".into(), Value::from(state.as_str()));
        }
        let unseen = !self.state.pushed.contains_key(&task.id);
        let base = self
            .state
            .bases
            .get(&task.id)
            .map(|b| seed(b, ADDED, &local, &remote));
        let mut decisions = merge_fields(&Input {
            fields: &fields,
            local: &local,
            remote: &remote,
            base: base.as_ref(),
            local_updated: &task.updated,
            remote_updated: &issue.updated_at,
            local_dirty: dirty,
            unseen,
            pull_only: BTreeSet::new(),
            unknown: issue.truncated.iter().cloned().collect(),
            refresh: BTreeSet::new(),
            no_base_push: Some(
                provider
                    .first_contact()
                    .iter()
                    .map(|f| (*f).to_owned())
                    .collect(),
            ),
        });
        // Taking the team's own word for the same type of status is no
        // conflict to tell anyone of.
        if unseen && same_type(self.mapping, self.model, &status, &state) {
            for d in decisions.iter_mut().filter(|d| d.field == "status") {
                d.conflict = false;
            }
        }
        let mut plan = self.plan(tasks, task, issue, (&remote, &local), &decisions, s);
        plan.keep.extend(issue.truncated.iter().cloned());
        if !plan.patch.is_empty() {
            match self.local.set(&task.id, std::mem::take(&mut plan.patch)) {
                Ok(()) => s.pulled += 1,
                Err(e) => s.errors.push(e),
            }
        }
        self.state
            .record_echo(&issue.id, &issue.updated_at, self.now_ms);
        let mut remote_after = remote.clone();
        let mut push_failed = false;
        if !plan.push.is_empty() {
            match self.update_issue(task, &issue.id, &plan.push, s) {
                Ok(updated) => {
                    remote_after = structure::known(board, &updated.values);
                    s.pushed += 1;
                }
                Err(e) => {
                    push_failed = true;
                    plan.keep.extend(plan.push.keys().cloned());
                    self.failed(s, &format!("push {}", task.id), &e)?;
                }
            }
        }
        let now = self.task(&task.id, s)?;
        if let Some(now) = now {
            fresh_in(board, now.clone());
            let mut quiet = Summary::default();
            let local_after = self.values_in(board, &now, &mut quiet);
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
        tasks: &[LocalTask],
        task: &LocalTask,
        issue: &Issue,
        (remote, local): (&Values, &Values),
        decisions: &[Decision],
        s: &mut Summary,
    ) -> Plan {
        let provider = self.tracker.provider();
        let mut plan = Plan::default();
        for d in decisions {
            match d.action {
                Action::Pull => {
                    let value = remote.get(&d.field).unwrap_or(&Value::Null);
                    let mapped = if d.field == "container" {
                        crate::containers::patch(tasks, Some(task), value).map(|p| {
                            // A parent issue Linear gives wins over a place.
                            for (k, v) in p {
                                plan.patch.entry(k).or_insert(v);
                            }
                            None
                        })
                    } else if d.field == "archived" {
                        let now = task.fields.get("archivedAt").is_some_and(|a| !a.is_null());
                        let want = value.as_bool() == Some(true);
                        if want != now {
                            let at = if want {
                                Value::from(crate::engine::iso(self.now_ms))
                            } else {
                                Value::Null
                            };
                            plan.patch.insert("archivedAt".into(), at);
                        }
                        Ok(None)
                    } else if structure::FIELDS.contains(&d.field.as_str()) {
                        let home = crate::containers::home(tasks, remote.get("container"));
                        plan.patch.extend(structure::patch(
                            tasks,
                            Some(task),
                            &d.field,
                            value,
                            home,
                        ));
                        Ok(None)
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
                        let v = structure::outgoing(tasks, &d.field, v, &issue.values);
                        plan.push.insert(d.field.clone(), v);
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
        plan
    }
}

/// Put `task` in `board` in place of the version read before.
fn fresh_in(board: &mut Vec<LocalTask>, task: LocalTask) {
    match board.iter_mut().find(|t| t.id == task.id) {
        Some(old) => *old = task,
        None => board.push(task),
    }
}
