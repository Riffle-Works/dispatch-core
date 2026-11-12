//! The push half of a pass: every linked task that changed is merged with
//! a fresh copy of its issue, and a task made since the link gets one.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::{Halt, Local, LocalTask, Pass, Summary, outstanding};
use crate::merge::{UNMAPPED, Values, millis, next_base};
use crate::tracker::Tracker;

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Push every changed linked task against a fresh copy of its issue,
    /// and create issues for new tasks made since the link.
    pub(crate) fn push(&mut self, s: &mut Summary, done: &BTreeSet<String>) -> Result<(), Halt> {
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

    pub(crate) fn create_remote(&mut self, task: &LocalTask, s: &mut Summary) -> Result<(), Halt> {
        let fields = self.fields();
        let local = self.remote_values(task, s)?;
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
            let base = next_base(&fields, &local, &issue.values, None, &BTreeSet::new());
            self.state.bases.insert(now.id.clone(), base);
            self.state.pushed.insert(now.id, now.updated);
        }
        Ok(())
    }
}
