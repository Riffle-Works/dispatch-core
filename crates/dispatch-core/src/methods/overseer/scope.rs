//! Which level of the company a conversation manages: Main over all, a
//! workspace project (a repo or folder), or a board initiative, board
//! project or milestone. Managers form two chains, the board's and the
//! workspace's, and both end at Main.
//!
//! A manager asks only the manager above it ([`parent`]); Main asks anyone.

use kernel::methods::Caller;
use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::live::save;
use super::store::{self, Conversation, Spec, TalkState};
use crate::methods::task::refs::TaskRef;

/// The level a conversation manages, and what it is at that level.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "level", rename_all = "kebab-case")]
pub enum Scope {
    /// The person's Main Overseer: every project, the top of both chains.
    #[default]
    Main,
    /// A workspace project's manager: its repo or folder. `project` is the
    /// project's id (its name or folder is taken too, as input).
    Workspace { project: String },
    /// A board initiative's manager.
    Initiative { task: TaskRef },
    /// A board project's manager: a task of kind `project`.
    BoardProject { task: TaskRef },
    /// A milestone's manager.
    Milestone { task: TaskRef },
}

impl Scope {
    /// What an older conversation, stored with `project` only, manages.
    pub fn of_project(project: Option<&str>) -> Scope {
        project.map_or(Scope::Main, |p| Scope::Workspace {
            project: p.to_owned(),
        })
    }

    /// The workspace project, for a workspace scope: what
    /// `Conversation.project` still says.
    pub fn workspace(&self) -> Option<&str> {
        match self {
            Scope::Workspace { project } => Some(project),
            _ => None,
        }
    }

    /// The board container and the kind of task it is, for a board scope.
    pub fn container(&self) -> Option<(&'static str, &TaskRef)> {
        match self {
            Scope::Initiative { task } => Some(("initiative", task)),
            Scope::BoardProject { task } => Some(("project", task)),
            Scope::Milestone { task } => Some(("milestone", task)),
            Scope::Main | Scope::Workspace { .. } => None,
        }
    }

    /// The level's own word, as a person reads it.
    pub fn level_word(&self) -> &'static str {
        match self {
            Scope::Main => "Main",
            Scope::Workspace { .. } => "workspace",
            Scope::Initiative { .. } => "initiative",
            Scope::BoardProject { .. } => "board project",
            Scope::Milestone { .. } => "milestone",
        }
    }
}

fn operator() -> Caller {
    Caller::new(kernel::methods::Transport::InProcess)
}

/// A live task, as `task.get` shows it; `None` when it is gone.
fn task(kernel: &Kernel, caller: Caller, t: &TaskRef) -> Option<Value> {
    kernel
        .call(
            caller,
            "task.get",
            json!({ "project": t.project, "id": t.id }),
        )
        .ok()
}

fn kind_of(task: &Value) -> &str {
    task["fields"]["kind"].as_str().unwrap_or("task")
}

/// The task `text` names from `from`'s board, on any board `caller` reads.
fn named(kernel: &Kernel, caller: Caller, from: &str, text: &str) -> Option<TaskRef> {
    let found = kernel
        .call(caller, "task.ref", json!({ "project": from, "text": text }))
        .ok()?;
    serde_json::from_value(found["found"].clone()).ok()
}

/// A scope as given (a project's name, a container's key) as stored: by
/// ids, checked to exist and to be the kind of container its level says.
pub fn resolve(kernel: &Kernel, caller: Caller, given: &Scope) -> Result<Scope, RpcError> {
    if let Scope::Workspace { project } = given {
        let p = kernel.read(|conn| crate::methods::project::resolve(conn, project))?;
        return Ok(Scope::Workspace { project: p.id });
    }
    let Some((kind, t)) = given.container() else {
        return Ok(Scope::Main);
    };
    let board = kernel.read(|conn| crate::methods::project::resolve(conn, &t.project))?;
    let found = named(kernel, caller, &board.id, &t.id).ok_or_else(|| {
        RpcError::not_found(format!("`{}` names no task on `{}`", t.id, board.name))
    })?;
    let is = task(kernel, caller, &found).map(|v| kind_of(&v).to_owned());
    if is.as_deref() != Some(kind) {
        let what = given.level_word();
        return Err(RpcError::invalid_params(format!(
            "`{}` is a {}, not a {what}",
            t.id,
            is.as_deref().unwrap_or("task")
        ))
        .hint("A manager's scope names a container of its own level."));
    }
    Ok(match given {
        Scope::Initiative { .. } => Scope::Initiative { task: found },
        Scope::BoardProject { .. } => Scope::BoardProject { task: found },
        _ => Scope::Milestone { task: found },
    })
}

/// The container of kind `want` that `t` sits under (its `parent`, then
/// its `initiatives`), on any board.
fn above(kernel: &Kernel, t: &TaskRef, want: &str) -> Option<TaskRef> {
    let me = task(kernel, operator(), t)?;
    let fields = &me["fields"];
    let names = fields["parent"].as_str().into_iter().chain(
        fields["initiatives"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    names
        .filter_map(|n| named(kernel, operator(), &t.project, n))
        .find(|r| task(kernel, operator(), r).is_some_and(|v| kind_of(&v) == want))
}

/// The manager above `scope`'s. The board chain climbs milestone → its
/// board project (else its own workspace) → its initiative → Main; the
/// workspace chain climbs a project → the project it is nested in → Main.
/// Main is its own top. A container that moved or was deleted reads as
/// sitting under nothing.
pub fn parent(kernel: &Kernel, scope: &Scope) -> Result<Scope, RpcError> {
    Ok(match scope {
        Scope::Main => Scope::Main,
        Scope::Workspace { project } => kernel
            .read(|conn| crate::methods::project_parent::ancestors(conn, project))?
            .into_iter()
            .next()
            .map_or(Scope::Main, |p| Scope::Workspace { project: p.id }),
        Scope::Milestone { task } => match above(kernel, task, "project") {
            Some(t) => Scope::BoardProject { task: t },
            None => Scope::Workspace {
                project: task.project.clone(),
            },
        },
        Scope::BoardProject { task } | Scope::Initiative { task } => {
            above(kernel, task, "initiative").map_or(Scope::Main, |t| Scope::Initiative { task: t })
        }
    })
}

/// Refuse an ask from `asker` to `target` unless `target` manages the
/// level above `asker`'s, or `asker` is Main (which asks anyone else).
pub fn may_ask(kernel: &Kernel, asker: &Scope, target: &Scope) -> Result<(), RpcError> {
    if asker == target {
        return Err(RpcError::invalid_params("that is you; do it yourself"));
    }
    if *asker == Scope::Main {
        return Ok(());
    }
    let up = parent(kernel, asker)?;
    if up == *target {
        return Ok(());
    }
    Err(RpcError::invalid_params(format!(
        "a {} manager asks only the manager above it: {}",
        asker.level_word(),
        name(kernel, &up)
    ))
    .hint("Do the rest yourself, or ask the manager above you to pass it on."))
}

/// The open conversation managing `scope`, the latest. An automation's
/// firing is never it.
pub fn of_scope(conn: &Connection, scope: &Scope) -> Result<Option<Conversation>, RpcError> {
    Ok(store::list(conn)?
        .into_iter()
        .rev()
        .find(|c| c.state != TalkState::Ended && c.automation.is_none() && c.scope == *scope))
}

/// The conversation managing `scope`, opened when there is none: with
/// `like`'s agent, model, program and environment, else the Main
/// Overseer's (Claude's defaults without one).
pub fn manager_for(
    w: &mut Write<'_>,
    scope: &Scope,
    like: Option<&Conversation>,
) -> Result<Conversation, RpcError> {
    if let Some(c) = of_scope(w.conn(), scope)? {
        return Ok(c);
    }
    let main = match like {
        Some(_) => None,
        None => store::list(w.conn())?
            .into_iter()
            .rev()
            .find(|c| c.scope == Scope::Main && c.automation.is_none()),
    };
    let like = like.or(main.as_ref());
    let spec = match like {
        Some(l) => {
            let from = store::spec(w.conn(), &l.id)?;
            Spec {
                program: from.program,
                env: from.env,
                ..Spec::default()
            }
        }
        None => Spec::default(),
    };
    let mut c = Conversation::new(
        like.map_or("claude", |l| l.agent.as_str()),
        like.and_then(|l| l.model.clone()),
        scope.clone(),
    );
    store::insert(w.conn(), &c, &spec)?;
    save(w, &mut c)?;
    Ok(c)
}

/// How a person reads `scope`: "Main", the workspace project's name, or
/// the container's level and title. Titles are written by people and
/// agents: one line, never with a double quote.
pub fn name(kernel: &Kernel, scope: &Scope) -> String {
    let clean = |s: &str| super::words::one_line(s, 100).replace('"', "'");
    if let Scope::Workspace { project } = scope {
        let found = kernel
            .read(|conn| crate::methods::project::resolve(conn, project))
            .map_or_else(|_| project.clone(), |p| p.name);
        return format!("the workspace \"{}\"", clean(&found));
    }
    let Some((_, t)) = scope.container() else {
        return "Main".into();
    };
    let title = task(kernel, operator(), t)
        .and_then(|v| {
            v["fields"]["title"]
                .as_str()
                .or(v["title"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| t.id.clone());
    format!("the {} \"{}\"", scope.level_word(), clean(&title))
}

/// What a manager's asks are signed with: "the manager of" its scope, or
/// none for Main, whose asks read as before.
pub fn signed(kernel: &Kernel, scope: &Scope) -> Option<String> {
    (*scope != Scope::Main).then(|| format!("the manager of {}", name(kernel, scope)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_read_and_write_by_level() {
        let m = Scope::Milestone {
            task: TaskRef {
                project: "p-1".into(),
                id: "e-1".into(),
            },
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(
            v,
            json!({ "level": "milestone", "task": { "project": "p-1", "id": "e-1" } })
        );
        let bp: Scope = serde_json::from_value(
            json!({ "level": "board-project", "task": { "project": "p", "id": "e-2" } }),
        )
        .unwrap();
        assert_eq!(bp.level_word(), "board project");
        assert_eq!(Scope::of_project(None), Scope::Main);
        assert_eq!(
            Scope::of_project(Some("p-1")).workspace(),
            Some("p-1"),
            "an old project conversation is that workspace's manager"
        );
    }
}
