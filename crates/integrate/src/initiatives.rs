//! Linear's initiatives on the board, one way: Linear to `initiative` tasks.
//!
//! An initiative is linked by its task's `external`
//! (`linear-initiative:<id>`). A pass makes those the board lacks, puts the
//! board's projects in them, and brings over what changed in Linear since
//! the last look (`SyncState::initiatives`); what someone changed here in
//! the meantime stays. Nothing is sent to Linear.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::containers::ContainerSummary;
use crate::engine::{Local, LocalTask};
use crate::linear::export::Initiative;
use crate::map::day;
use crate::merge::Values;
use crate::place::text;
use crate::state::SyncState;
use crate::workspace::{ContainerKind, Workspace};

/// They change rarely, and are read whole: a timed pass looks this often.
pub const EVERY_MS: i64 = 10 * 60 * 1000;

/// A task's `external` for a Linear initiative.
pub fn external(id: &str) -> String {
    format!("linear-initiative:{id}")
}

/// The initiatives that are this team's: one holding any of its `projects`
/// (itself or through a sub-initiative), one it leads, and one that is
/// nobody's yet (no projects and no lead team in it), unless it sits under
/// another team's. By id.
pub fn ours(all: &[Initiative], projects: &BTreeSet<&str>, team: &str) -> BTreeSet<String> {
    let by_id: BTreeMap<&str, &Initiative> = all.iter().map(|i| (i.id.as_str(), i)).collect();
    // Each says what it holds to everything above it.
    let (mut mine, mut taken) = (BTreeSet::new(), BTreeSet::new());
    for i in all {
        let leads = i.lead_team.as_deref();
        let is_mine = i.projects.iter().any(|p| projects.contains(p.as_str()))
            || leads.is_some_and(|t| t == team);
        let is_taken = is_mine || leads.is_some() || !i.projects.is_empty();
        let (mut at, mut seen) = (Some(i.id.as_str()), BTreeSet::new());
        while let Some(id) = at.filter(|id| seen.insert(*id)) {
            if is_mine {
                mine.insert(id);
            }
            if is_taken {
                taken.insert(id);
            }
            at = by_id.get(id).and_then(|i| i.parent.as_deref());
        }
    }
    let kept = |i: &Initiative| {
        let (mut at, mut seen) = (Some(i.id.as_str()), BTreeSet::new());
        while let Some(id) = at.filter(|id| seen.insert(*id)) {
            if mine.contains(id) {
                return true;
            }
            if taken.contains(id) {
                return false;
            }
            at = by_id.get(id).and_then(|i| i.parent.as_deref());
        }
        true
    };
    all.iter()
        .filter(|i| kept(i))
        .map(|i| i.id.clone())
        .collect()
}

/// An initiative's own status on the board, from Linear's.
fn status(i: &Initiative) -> Option<&'static str> {
    Some(match i.status.as_deref()? {
        "Proposed" | "Planned" => "proposed",
        "Active" => "active",
        "Completed" => "completed",
        "Canceled" => "canceled",
        _ => return None,
    })
}

/// The task fields one holds, its parent aside.
fn fields(i: &Initiative) -> Values {
    let mut v = Values::new();
    v.insert("title".into(), json!(i.name));
    v.insert(
        "body".into(),
        json!(i.description.as_deref().unwrap_or("").trim_end()),
    );
    v.insert(
        "dueDate".into(),
        day(i.target_date.as_deref().map(Value::from).as_ref()),
    );
    if let Some(s) = status(i) {
        v.insert("containerStatus".into(), json!(s));
    }
    v
}

/// What to set on `task` so it follows `now`: what differs from `before`,
/// or, never seen before, what the task lacks.
fn change(task: &LocalTask, before: Option<&Initiative>, now: &Initiative) -> Values {
    let mut out = fields(now);
    let was = before.map(fields);
    out.retain(|k, v| {
        let here = task.fields.get(k);
        if here == Some(v) {
            return false;
        }
        match &was {
            Some(was) => was.get(k) != Some(v),
            None => here.is_none_or(|h| h.is_null() || h == ""),
        }
    });
    out
}

/// One look at Linear's initiatives.
pub struct Initiatives<'a, L: Local> {
    pub local: &'a mut L,
    pub workspace: &'a dyn Workspace,
    pub state: &'a mut SyncState,
    /// The connected team's Linear id.
    pub team: &'a str,
    pub now_ms: i64,
}

impl<L: Local> std::fmt::Debug for Initiatives<'_, L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Initiatives")
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

impl<L: Local> Initiatives<'_, L> {
    /// Bring them over, counting into `s`. A timed pass (`import` off)
    /// reads Linear at most every [`EVERY_MS`], and only for a board that
    /// has some of the team's projects: the first pass only links, so
    /// until an import there is nothing to put in one.
    pub fn run(mut self, import: bool, s: &mut ContainerSummary) {
        let due = self
            .state
            .initiatives_at_ms
            .is_none_or(|at| self.now_ms - at >= EVERY_MS);
        if !import && !due {
            return;
        }
        if let Err(e) = self.pass(import, s) {
            s.errors.push(format!("initiatives: {e}"));
        }
    }

    fn pass(&mut self, import: bool, s: &mut ContainerSummary) -> Result<(), String> {
        let tasks = self.local.tasks()?;
        let linked = |prefix: &str| -> BTreeMap<String, String> {
            tasks
                .iter()
                .filter_map(|t| {
                    let id = text(t, "external")?.strip_prefix(prefix)?;
                    Some((id.to_owned(), t.id.clone()))
                })
                .collect()
        };
        let projects = linked(&ContainerKind::Project.external(""));
        if projects.is_empty() && !import {
            return Ok(());
        }
        // Read before it is tried again, so one that fails is not asked for
        // on every pass.
        self.state.initiatives_at_ms = Some(self.now_ms);
        let all = self.workspace.initiatives().map_err(|e| e.to_string())?;
        let mut here = linked(&external(""));
        let theirs: BTreeSet<&str> = projects.keys().map(String::as_str).collect();
        let kept = ours(&all, &theirs, self.team);
        let mut made = BTreeSet::new();
        for i in &all {
            let before = self.state.initiatives.get(&i.id);
            if let Some(id) = here.get(&i.id) {
                let Some(task) = tasks.iter().find(|t| &t.id == id) else {
                    continue;
                };
                let set = change(task, before, i);
                if !set.is_empty() {
                    self.local.set(id, set)?;
                    s.pulled += 1;
                }
            } else if kept.contains(&i.id)
                // Seen before and gone from the board: someone removed it.
                && (import || before.is_none())
                && self.local.linked_elsewhere(&external(&i.id)).is_none()
            {
                let mut new = fields(i);
                new.insert("kind".into(), json!("initiative"));
                new.insert("external".into(), json!(external(&i.id)));
                let id = self.local.create(new)?;
                s.created_local += 1;
                made.insert(i.id.clone());
                here.insert(i.id.clone(), id);
            }
        }
        self.nest(&all, &tasks, &here, &made)?;
        self.hold(&all, &tasks, &here, &projects, &made)?;
        for i in all {
            if here.contains_key(&i.id) || self.state.initiatives.contains_key(&i.id) {
                self.state.initiatives.insert(i.id.clone(), i);
            }
        }
        Ok(())
    }

    /// Put each under the initiative it is under in Linear.
    fn nest(
        &mut self,
        all: &[Initiative],
        tasks: &[LocalTask],
        here: &BTreeMap<String, String>,
        made: &BTreeSet<String>,
    ) -> Result<(), String> {
        for i in all {
            let Some(id) = here.get(&i.id) else { continue };
            let before = self
                .state
                .initiatives
                .get(&i.id)
                .filter(|_| !made.contains(&i.id));
            let now = tasks
                .iter()
                .find(|t| &t.id == id)
                .and_then(|t| text(t, "parent"));
            let want = i.parent.as_ref().and_then(|p| here.get(p));
            let moved = before.map_or(now.is_none(), |b| b.parent != i.parent);
            if moved && now != want.map(String::as_str) {
                self.local
                    .set(id, Values::from([("parent".to_owned(), json!(want))]))?;
            }
        }
        Ok(())
    }

    /// Put the board's projects in the initiatives that hold them in
    /// Linear, and take them out of those that stopped.
    fn hold(
        &mut self,
        all: &[Initiative],
        tasks: &[LocalTask],
        here: &BTreeMap<String, String>,
        projects: &BTreeMap<String, String>,
        made: &BTreeSet<String>,
    ) -> Result<(), String> {
        for (project, task) in projects {
            let Some(t) = tasks.iter().find(|t| &t.id == task) else {
                continue;
            };
            let was: Vec<&str> = t
                .fields
                .get("initiatives")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let mut list = was.clone();
            for i in all {
                let Some(id) = here.get(&i.id).map(String::as_str) else {
                    continue;
                };
                let before = self
                    .state
                    .initiatives
                    .get(&i.id)
                    .filter(|_| !made.contains(&i.id))
                    .map(|b| b.projects.contains(project));
                match (before, i.projects.contains(project)) {
                    (None | Some(false), true) if !list.contains(&id) => list.push(id),
                    (Some(true), false) => list.retain(|x| *x != id),
                    _ => {}
                }
            }
            if list != was {
                let set = Values::from([("initiatives".to_owned(), json!(list))]);
                self.local.set(task, set)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
