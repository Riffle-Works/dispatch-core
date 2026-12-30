//! The push half of a pass: every linked task that changed is merged with
//! a fresh copy of its issue, and a task made since the link gets one.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::{Halt, Local, LocalTask, Pass, Summary, outstanding};
use crate::merge::{UNMAPPED, Values, field_hash, millis, next_base};
use crate::tracker::Tracker;

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Create issues for new tasks made since the link (parents before
    /// their children, so a sub-issue finds its parent), then push every
    /// linked task that changed, or whose values the mapping or a newly
    /// linked task now reads differently, against a fresh copy of its
    /// issue.
    pub(crate) fn push(&mut self, s: &mut Summary, done: &BTreeSet<String>) -> Result<(), Halt> {
        let since = self
            .state
            .bootstrapped
            .as_deref()
            .and_then(millis)
            .unwrap_or(i64::MAX);
        let tasks = self.tasks(s)?;
        let mut fresh: Vec<&LocalTask> = Vec::new();
        for task in tasks.iter().filter(|t| !done.contains(&t.id)) {
            if self.linked(task).is_some() {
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
            if !derived && !container && new {
                fresh.push(task);
            }
        }
        fresh.sort_by_key(|t| crate::structure::depth(&tasks, t));
        for task in fresh {
            let now = self.tasks(s)?;
            let task = now.iter().find(|t| t.id == task.id).unwrap_or(task);
            self.create_remote(task, s)?;
        }
        self.resend(s, &mut done.clone(), None)
    }

    /// Push every linked task (of `only`, when given) that changed or is
    /// [stale](Self::stale), skipping those in `seen`.
    pub(crate) fn resend(
        &mut self,
        s: &mut Summary,
        seen: &mut BTreeSet<String>,
        only: Option<&[String]>,
    ) -> Result<(), Halt> {
        let tasks = self.tasks(s)?;
        let mut board = tasks.clone();
        for task in &tasks {
            if seen.contains(&task.id) || only.is_some_and(|o| !o.contains(&task.id)) {
                continue;
            }
            let Some(issue_id) = self.linked(task).map(str::to_owned) else {
                continue;
            };
            let dirty = outstanding(&task.updated, self.state.pushed.get(&task.id));
            if !dirty && !self.stale(&tasks, task) {
                continue;
            }
            match self.tracker.get(std::slice::from_ref(&issue_id)) {
                Ok(found) => match found.first() {
                    Some(issue) => self.reconcile(&mut board, (task, dirty), issue, s, seen)?,
                    None => s
                        .errors
                        .push(format!("{}: its issue {issue_id} is gone", task.id)),
                },
                Err(e) => self.failed(s, &format!("fetch {issue_id}"), &e)?,
            }
        }
        Ok(())
    }

    /// A linked task whose values, as the sync now reads them, differ from
    /// what it last synced: a status a new mapping names, a blocker whose
    /// issue was just made, or a field synced since the base was made.
    fn stale(&self, tasks: &[LocalTask], task: &LocalTask) -> bool {
        let Some(base) = self.state.bases.get(&task.id) else {
            return false;
        };
        let local = self.values_in(tasks, task, &mut Summary::default());
        self.fields().iter().any(|f| {
            base.local
                .get(*f)
                .is_none_or(|h| *h != field_hash(local.get(*f)))
        })
    }

    pub(crate) fn create_remote(&mut self, task: &LocalTask, s: &mut Summary) -> Result<(), Halt> {
        let fields = self.fields();
        let local = self.remote_values(task, s)?;
        let tasks = self.tasks(s)?;
        let send: Values = local
            .iter()
            .filter(|(k, v)| v.as_str() != Some(UNMAPPED) && fields.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let issue = match self.create_issue(task, &send, s) {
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
            let remote = crate::structure::known(&tasks, &issue.values);
            let base = next_base(&fields, &local, &remote, None, &BTreeSet::new());
            self.state.bases.insert(now.id.clone(), base);
            self.state.pushed.insert(now.id, now.updated);
        }
        Ok(())
    }
}
