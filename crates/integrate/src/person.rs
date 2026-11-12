//! Writing to the service as the right someone: the fields a signed-in
//! person set last go with their own token, so the service shows the edit
//! as theirs; everything else, labels made and containers included, goes
//! with the connection's token. Ported from the old daemon's
//! `personEdits.ts`, keyed by who set the field on the board.

use serde_json::Value;

use crate::engine::{Local, LocalTask, Pass, Summary};
use crate::merge::Values;
use crate::tracker::{ErrorKind, Issue, Provider, Tracker, TrackerError};

/// The fields that may go out as the person. Labels, containers and
/// comments go as the connection, as before.
pub const PERSON_FIELDS: &[&str] = &["title", "body", "status", "priority", "assignee"];

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Whether the signed-in person set this field of the task last.
    fn mine(&self, task: &LocalTask, field: &str) -> bool {
        self.person.is_some_and(|p| {
            PERSON_FIELDS.contains(&field) && task.authors.get(field).is_some_and(|a| a == p.actor)
        })
    }

    /// Make the labels the values carry that Linear lacks, when the
    /// connection says to.
    fn ensure_labels(&self, values: &Values, s: &mut Summary) -> Result<(), TrackerError> {
        if !self.mapping.create_labels || self.tracker.provider() != Provider::Linear {
            return Ok(());
        }
        let names: Vec<String> = values
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        let made = self.tracker.ensure_labels(&names)?;
        s.created_labels.extend(made);
        Ok(())
    }

    fn refused_note(task: &LocalTask, s: &mut Summary) {
        s.errors.push(format!(
            "{}: the service refused the signed-in person's token; sent as the connection",
            task.id
        ));
    }

    /// Send changed values to an issue, the person's fields as them.
    pub(crate) fn update_issue(
        &mut self,
        task: &LocalTask,
        issue_id: &str,
        push: &Values,
        s: &mut Summary,
    ) -> Result<Issue, TrackerError> {
        self.ensure_labels(push, s)?;
        let (mut mine, mut rest): (Values, Values) = push
            .clone()
            .into_iter()
            .partition(|(field, _)| self.mine(task, field));
        let mut last = None;
        if let Some(person) = self.person.filter(|_| !mine.is_empty()) {
            match person.tracker.update(issue_id, &mine) {
                Ok(issue) => {
                    self.state
                        .record_echo(&issue.id, &issue.updated_at, self.now_ms);
                    s.as_person += 1;
                    last = Some(issue);
                }
                Err(e) if e.kind == ErrorKind::Auth => {
                    Self::refused_note(task, s);
                    rest.append(&mut mine);
                }
                Err(e) => return Err(e),
            }
        }
        if !rest.is_empty() {
            let issue = self.tracker.update(issue_id, &rest)?;
            self.state
                .record_echo(&issue.id, &issue.updated_at, self.now_ms);
            last = Some(issue);
        }
        last.ok_or_else(|| TrackerError::new(ErrorKind::Api, "nothing was sent"))
    }

    /// Make the issue for a task: as the person when they wrote its title.
    pub(crate) fn create_issue(
        &mut self,
        task: &LocalTask,
        send: &Values,
        s: &mut Summary,
    ) -> Result<Issue, TrackerError> {
        self.ensure_labels(send, s)?;
        if let Some(person) = self.person.filter(|_| self.mine(task, "title")) {
            match person.tracker.create(send) {
                Ok(issue) => {
                    s.as_person += 1;
                    return Ok(issue);
                }
                Err(e) if e.kind == ErrorKind::Auth => Self::refused_note(task, s),
                Err(e) => return Err(e),
            }
        }
        self.tracker.create(send)
    }
}
