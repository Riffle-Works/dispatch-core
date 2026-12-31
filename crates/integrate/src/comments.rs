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

use crate::engine::{Halt, Incoming, Local, Pass, Summary};
use crate::tracker::Tracker;

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// Carry comments across: a remote comment not seen before becomes a
    /// task comment; a task comment that came from nowhere is posted.
    pub(crate) fn comments(&mut self, s: &mut Summary) -> Result<(), Halt> {
        let provider = self.tracker.provider().word();
        for task in self.tasks(s)? {
            let Some(issue) = self.linked(&task).map(str::to_owned) else {
                continue;
            };
            let remote = match self.tracker.comments(&issue) {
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
            let fresh: Vec<_> = remote
                .iter()
                .filter(|c| !self.state.comments.contains_key(&c.id))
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
        Ok(())
    }
}
