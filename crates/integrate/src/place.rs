//! An issue's place: the project and milestone its task sits under, read
//! from the board's parent chain and written back from Linear's.

use serde_json::{Value, json};

use crate::engine::{Halt, Local, LocalTask, Pass, Summary};
use crate::map::to_remote;
use crate::merge::Values;
use crate::tracker::Tracker;
use crate::workspace::ContainerKind;

/// How far up a parent chain to look.
const DEPTH: usize = 32;

pub(crate) fn find<'t>(tasks: &'t [LocalTask], id: &str) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| t.id == id)
}

pub(crate) fn text<'a>(t: &'a LocalTask, field: &str) -> Option<&'a str> {
    t.fields.get(field).and_then(Value::as_str)
}

/// The Linear id a task is linked to as a container of `kind`.
fn linked_as(t: &LocalTask, kind: ContainerKind) -> Option<&str> {
    text(t, "external")?.strip_prefix(&format!("linear-{}:", kind.task_kind()))
}

pub(crate) fn by_external<'t>(
    tasks: &'t [LocalTask],
    kind: ContainerKind,
    id: &str,
) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| linked_as(t, kind) == Some(id))
}

/// The nearest linked project at or above `start`.
pub(crate) fn project_above(tasks: &[LocalTask], start: Option<&str>) -> Option<String> {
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
