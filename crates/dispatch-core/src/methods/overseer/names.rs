//! What the ids in Needs you are called: each task's key and title, each
//! project's name, each session's program, label and folder. Read once per
//! sweep or `overseer.attention`, so an item can be shown by name.

use std::collections::BTreeMap;

use kernel::Kernel;
use serde_json::{Value, json};

use super::flag::{NAMES_SOURCE, Names, Waiting};
use super::words::one_line;
use crate::methods::project;
use crate::methods::task::board::Board;
use crate::methods::task::keys::project_key;

/// A task's key and title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskName {
    pub key: Option<String>,
    pub title: String,
}

/// A session's program, label and folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionName {
    pub client: Option<String>,
    pub label: Option<String>,
    pub cwd: Option<String>,
}

/// Names by id. Empty when nothing could be read: items then go by ids.
#[derive(Debug, Clone, Default)]
pub struct Index {
    /// By `(project, task)`.
    pub tasks: BTreeMap<(String, String), TaskName>,
    pub projects: BTreeMap<String, String>,
    pub sessions: BTreeMap<String, SessionName>,
}

/// What a session's own words may be on a screen: one line, cut short.
fn line(v: &Value, n: usize) -> Option<String> {
    v.as_str().map(|t| one_line(t, n)).filter(|t| !t.is_empty())
}

impl Index {
    /// Read every project's tasks and this machine's sessions. A project
    /// that cannot be read is left out, never an error: names are a nicety.
    pub fn load(kernel: &Kernel, board: &Board) -> Self {
        let mut out = Self::default();
        for p in kernel.read(project::all).unwrap_or_default() {
            out.projects.insert(p.id.clone(), p.name.clone());
            let key = project_key(&p).ok();
            let _ = kernel.read(|conn| {
                board.read(conn, &p, |state, _| {
                    for (id, task) in state.tasks.iter().filter(|(_, t)| !t.removed) {
                        let title = task.value("title").and_then(Value::as_str).unwrap_or("");
                        let name = TaskName {
                            key: key.as_deref().and_then(|k| {
                                home::model::keys::number_of(task)
                                    .map(|n| home::model::keys::format_key(k, n))
                            }),
                            title: one_line(title, 120),
                        };
                        out.tasks.insert((p.id.clone(), id.clone()), name);
                    }
                    Ok(())
                })
            });
        }
        let listed = kernel
            .call(runner::operator(), "session.list", json!({ "ended": true }))
            .unwrap_or_default();
        for s in listed["sessions"].as_array().into_iter().flatten() {
            let Some(id) = s["id"].as_str() else { continue };
            out.sessions.insert(
                id.to_owned(),
                SessionName {
                    client: line(&s["client"], 40),
                    label: line(&s["label"], 120).or_else(|| line(&s["purpose"], 120)),
                    cwd: line(&s["cwd"], 300),
                },
            );
        }
        out
    }

    /// A task's key, when it has one.
    pub fn key(&self, project: &str, task: &str) -> Option<String> {
        self.tasks
            .get(&(project.to_owned(), task.to_owned()))
            .and_then(|t| t.key.clone())
    }

    /// What `w`'s ids are called, as far as this index knows.
    pub fn names(&self, w: &Waiting) -> Names {
        let task = match (&w.project, &w.task) {
            (Some(p), Some(t)) => self.tasks.get(&(p.clone(), t.clone())),
            _ => None,
        };
        let session = w.session.as_ref().and_then(|s| self.sessions.get(s));
        Names {
            source: NAMES_SOURCE.into(),
            key: task.and_then(|t| t.key.clone()),
            title: task.map(|t| t.title.clone()).filter(|t| !t.is_empty()),
            project: w
                .project
                .as_ref()
                .and_then(|p| self.projects.get(p))
                .cloned(),
            client: session.and_then(|s| s.client.clone()),
            label: session.and_then(|s| s.label.clone()),
            cwd: session.and_then(|s| s.cwd.clone()),
        }
    }
}

/// A task as a person names it: its key and title ("APP-4 Connectors"),
/// or its id when its board cannot be read.
pub fn task_name(kernel: &Kernel, board: &Board, project: &str, task: &str) -> String {
    let Ok(p) = kernel.read(|c| project::resolve(c, project)) else {
        return task.to_owned();
    };
    let key = project_key(&p).ok();
    let named = kernel.read(|conn| {
        board.read(conn, &p, |state, _| {
            Ok(state.live(task).map(|t| {
                let title = one_line(t.value("title").and_then(Value::as_str).unwrap_or(""), 80);
                let key = key.as_deref().and_then(|k| {
                    home::model::keys::number_of(t).map(|n| home::model::keys::format_key(k, n))
                });
                match key {
                    Some(k) if title.is_empty() => k,
                    Some(k) => format!("{k} {title}"),
                    None if title.is_empty() => task.to_owned(),
                    None => title,
                }
            }))
        })
    });
    named.ok().flatten().unwrap_or_else(|| task.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::overseer::flag::{self, RunRef, RunView};

    #[test]
    fn an_item_is_named_by_its_task_key_title_and_project() {
        let mut ix = Index::default();
        ix.projects.insert("p-1".into(), "dispatch-app".into());
        ix.tasks.insert(
            ("p-1".into(), "t-1".into()),
            TaskName {
                key: Some("APP-3".into()),
                title: "Edit every field".into(),
            },
        );
        let r = RunRef {
            id: "r-1".into(),
            project: "p-1".into(),
            task: "t-1".into(),
            key: ix.key("p-1", "t-1"),
        };
        let w = flag::run(
            &r,
            &RunView {
                state: "failed".into(),
                ..RunView::default()
            },
        )
        .remove(0);
        let n = ix.names(&w);
        assert_eq!(n.key.as_deref(), Some("APP-3"));
        assert_eq!(n.title.as_deref(), Some("Edit every field"));
        assert_eq!(n.project.as_deref(), Some("dispatch-app"));
        assert_eq!(n.source, NAMES_SOURCE);
        assert!(w.todo.contains("task APP-3"), "{}", w.todo);
    }
}
