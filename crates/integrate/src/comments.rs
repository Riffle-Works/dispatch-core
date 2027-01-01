//! Carrying comments between a task and its issue. Appends are never
//! edited in Dispatch, so a comment is copied once each way and later edits
//! on the service are not followed.
//!
//! Only comments made after the sync first looks at a task cross: what was
//! there already, on either side, is marked seen and stays put. Posting the
//! board's comments to the service is off unless the connection turns it
//! on. A comment that comes in keeps its author apart from its body and is
//! marked as outside text.

use std::collections::BTreeMap;

use crate::engine::{Halt, Incoming, Local, Pass, Summary, iso};
use crate::tracker::{Comment, Tracker, TrackerError};

type ByIssue = BTreeMap<String, Vec<Comment>>;

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// The team's comments since the last pass by issue, and the newest
    /// one's time; no map from a service read issue by issue.
    fn recent(&self) -> Result<(Option<ByIssue>, Option<String>), TrackerError> {
        let since = self.state.comments_cursor.as_ref();
        let since = since.or(self.state.bootstrapped.as_ref()).cloned();
        let since = since.unwrap_or_else(|| iso(self.now_ms));
        let Some(all) = self.tracker.comments_since(&since)? else {
            return Ok((None, None));
        };
        let newest = all.iter().map(|r| r.created_at.clone()).max();
        let mut by_issue = ByIssue::new();
        for r in all {
            by_issue.entry(r.issue).or_default().push(r.comment);
        }
        Ok((Some(by_issue), newest))
    }

    /// Carry comments across: a remote comment not seen before becomes a
    /// task comment; a task comment that came from nowhere is posted. A
    /// service that can gives the team's new comments at once, so a pass
    /// costs the same however many issues are linked.
    pub(crate) fn comments(&mut self, s: &mut Summary) -> Result<(), Halt> {
        let provider = self.tracker.provider().word();
        let (mut recent, newest) = match self.recent() {
            Ok(r) => r,
            Err(e) => return self.failed(s, "comments", &e),
        };
        for task in self.tasks(s)? {
            let Some(issue) = self.linked(&task).map(str::to_owned) else {
                continue;
            };
            let read = match &mut recent {
                Some(by_issue) => Ok(by_issue.remove(&issue).unwrap_or_default()),
                None => self.tracker.comments(&issue),
            };
            let remote = match read {
                Ok(c) => c,
                Err(e) => {
                    self.failed(s, &format!("comments of {issue}"), &e)?;
                    continue;
                }
            };
            if self.state.comment_tasks.insert(task.id.clone()) {
                // First look: everything already there counts as synced.
                for c in &remote {
                    self.state
                        .comments
                        .entry(c.id.clone())
                        .or_insert_with(|| format!("{}/before", task.id));
                }
                for c in task.comments.iter().filter(|c| c.external.is_none()) {
                    self.state.held_comments.insert(c.key.clone());
                }
                continue;
            }
            if remote.is_empty() && !self.mapping.push_comments {
                continue;
            }
            let posted: BTreeMap<&String, &String> =
                self.state.comments.iter().map(|(r, l)| (l, r)).collect();
            let mut to_post = Vec::new();
            for c in &task.comments {
                if self.mapping.push_comments
                    && c.external.is_none()
                    && !posted.contains_key(&c.key)
                    && !self.state.held_comments.contains(&c.key)
                {
                    to_post.push(c.clone());
                }
            }
            // An import may have brought one over since the last pass.
            let here = |id: &str| {
                let external = format!("{provider}-comment:{id}");
                let mut held = task.comments.iter().filter_map(|l| l.external.as_ref());
                held.any(|e| *e == external)
            };
            let fresh: Vec<_> = remote
                .iter()
                .filter(|c| !self.state.comments.contains_key(&c.id) && !here(&c.id))
                .collect();
            for c in fresh {
                let incoming = Incoming {
                    source: provider.to_owned(),
                    external: format!("{provider}-comment:{}", c.id),
                    author: c.author.clone(),
                    body: c.body.clone(),
                };
                match self.local.comment(&task.id, &incoming) {
                    Ok(()) => {
                        self.state
                            .comments
                            .insert(c.id.clone(), format!("{}/pulled", task.id));
                        s.comments_pulled += 1;
                        if !s.changed.contains(&issue) {
                            s.changed.push(issue.clone());
                        }
                    }
                    Err(e) => s.errors.push(e),
                }
            }
            for c in to_post {
                // A link to a task opens in Dispatch alone: there it is its words.
                let text = home::linked::plain(&c.text);
                match self.tracker.add_comment(&issue, &text) {
                    Ok(made) => {
                        self.state.comments.insert(made.id, c.key.clone());
                        s.comments_pushed += 1;
                    }
                    Err(e) => self.failed(s, &format!("comment on {issue}"), &e)?,
                }
            }
        }
        if newest.is_some() {
            self.state.comments_cursor = newest;
        }
        Ok(())
    }
}
