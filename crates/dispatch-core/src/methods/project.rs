//! The project registry: the folders this machine's core works in.
//!
//! Phase 2 hangs tasks and `home` off these records. Here they are the
//! kernel's first real data: stored, listed, and announced as events.

use std::path::{Path, PathBuf};
use terminals::platform::Canonical as _;

use kernel::Write;
use kernel::methods::{MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "project/0001-projects",
        sql: "CREATE TABLE projects (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL UNIQUE,
                  path TEXT NOT NULL UNIQUE,
                  added_at_ms INTEGER NOT NULL
              );",
    },
    Migration {
        id: "project/0002-home",
        sql: "ALTER TABLE projects ADD COLUMN home_machine TEXT;
              ALTER TABLE projects ADD COLUMN home_project TEXT;",
    },
    Migration {
        id: "project/0003-parent",
        sql: "ALTER TABLE projects ADD COLUMN parent TEXT;",
    },
];

/// Where a linked project's home is: another machine's core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Home {
    /// The machine, as `machine list` names it.
    pub machine: String,
    /// The project's id on that machine.
    pub project: String,
}

/// A registered project.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Stable id, such as `p-3f9a1c`.
    pub id: String,
    /// Unique on this machine. Defaults to the folder's name.
    pub name: String,
    /// The folder, absolute and with symlinks resolved.
    pub path: String,
    /// When it was added, in milliseconds since the Unix epoch.
    pub added_at_ms: i64,
    /// Set when the project's home is another machine; absent when it is
    /// this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<Home>,
    /// The git repo its folder is in, by its top level; absent outside one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// For a project that is a folder inside its repo (a monorepo's
    /// `apps/web`): that folder, relative to `repo`. Runs start there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    /// The project this one is nested under, by id; absent at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

impl Project {
    /// Fill in `repo` and `subdir` from its folder.
    fn located(mut self) -> Self {
        if let Some((repo, subdir)) = super::repo::locate(Path::new(&self.path)) {
            self.repo = Some(repo);
            self.subdir = subdir;
        }
        self
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AddParams {
    /// The project's folder. Relative paths are resolved against the
    /// caller's working directory before they are sent.
    path: String,
    /// A name for it. Defaults to the folder's name.
    name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    /// The project's id, name or path.
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectList {
    projects: Vec<Project>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectAdded {
    project: Project,
}

/// `project.add`'s answer: the project, and what its folder lacks.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Added {
    #[serde(flatten)]
    project: Project,
    /// Set when the folder has no `.dispatch/config.yml`: what that leaves
    /// out, and a config to start from.
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectRemoved {
    /// The removed project's id.
    id: String,
}

/// Add the project methods, events, snapshot part and migrations. Removing a
/// project closes its board in `homes`.
pub fn register(table: &mut MethodTable, homes: std::sync::Arc<crate::homes::Homes>) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<ProjectAdded>(
        "project.added",
        "A project was registered.",
        "Append `project` to `projects`.",
    ));
    table.add_event(event::<ProjectRemoved>(
        "project.removed",
        "A project was unregistered.",
        "Remove the project whose `id` matches from `projects`.",
    ));
    table.add_snapshot(snapshot("projects", list));
    super::project_parent::register(table);
    table.add(
        method(
            "project.add",
            "Register a folder as a project.\n\n\
             The folder must exist. Its path and name must not already be registered.",
            |ctx, p: AddParams| {
                let path = canonical_dir(&p.path)?;
                let name = match p.name {
                    Some(name) => check_name(&name)?,
                    None => default_name(&path)?,
                };
                let project = ctx.kernel.write(|w| add(w, &path, &name))?;
                let notice = runner::config::missing_notice(&path);
                Ok(Added { project, notice })
            },
        )
        .positional(&["path"])
        .paths(&["path"])
        .render(render_added),
    );
    table.add(
        method(
            "project.list",
            "List registered projects.",
            |ctx, _: ListParams| {
                Ok(ProjectList {
                    projects: ctx.kernel.read(list)?,
                })
            },
        )
        .render(render_list),
    );
    table.add(
        method(
            "project.remove",
            "Unregister a project. Its folder is left untouched; its open follow-ups are dropped.",
            move |ctx, p: RemoveParams| {
                let removed = ctx.kernel.write(|w| remove(w, &p.project))?;
                homes.close(&removed.id);
                Ok(removed)
            },
        )
        .positional(&["project"])
        .render(render_one),
    );
}

/// `raw` with a leading `~` read as `home`, as a shell would.
fn from_home(raw: &str, home: Option<PathBuf>) -> PathBuf {
    match (raw.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(raw),
    }
}

/// Resolve `raw` to an absolute folder that exists.
pub fn canonical_dir(raw: &str) -> Result<PathBuf, RpcError> {
    let path = from_home(raw, std::env::home_dir());
    if !path.is_absolute() {
        return Err(
            RpcError::invalid_params(format!("`{raw}` is not an absolute path"))
                .hint("The CLI resolves relative paths for you; API callers send absolute ones."),
        );
    }
    let resolved = path
        .canonical()
        .map_err(|err| RpcError::invalid_params(format!("cannot read `{raw}`: {err}")))?;
    if !resolved.is_dir() {
        return Err(RpcError::invalid_params(format!("`{raw}` is not a folder")));
    }
    Ok(resolved)
}

pub fn check_name(name: &str) -> Result<String, RpcError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 100 || trimmed.chars().any(char::is_control) {
        return Err(RpcError::invalid_params(
            "a project name is 1 to 100 printable characters",
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn default_name(path: &Path) -> Result<String, RpcError> {
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    check_name(&base).map_err(|_| {
        RpcError::invalid_params(format!("{} has no usable folder name", path.display()))
            .hint("Pass --name.")
    })
}

fn path_text(path: &Path) -> Result<String, RpcError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| RpcError::invalid_params(format!("{} is not valid UTF-8", path.display())))
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        added_at_ms: row.get(3)?,
        home: match (
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
        ) {
            (Some(machine), Some(project)) => Some(Home { machine, project }),
            _ => None,
        },
        repo: None,
        subdir: None,
        parent: row.get(6)?,
    })
}

const COLUMNS: &str = "id, name, path, added_at_ms, home_machine, home_project, parent";

pub(super) fn list(conn: &Connection) -> Result<Vec<Project>, RpcError> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM projects ORDER BY name"))?;
    let projects: Vec<Project> = stmt.query_map([], from_row)?.collect::<Result<_, _>>()?;
    Ok(projects.into_iter().map(Project::located).collect())
}

/// Every registered project.
pub fn all(conn: &Connection) -> Result<Vec<Project>, RpcError> {
    list(conn)
}

/// The project `key` names: its id, name or folder, or any path inside its
/// folder (the deepest project wins).
pub fn resolve(conn: &Connection, key: &str) -> Result<Project, RpcError> {
    if let Some(project) = find(conn, key)? {
        return Ok(project);
    }
    let inside = Path::new(key).canonical().ok().and_then(|path| {
        list(conn)
            .ok()?
            .into_iter()
            .filter(|p| path.starts_with(&p.path))
            .max_by_key(|p| p.path.len())
    });
    inside.ok_or_else(|| {
        RpcError::not_found(format!("no project `{key}`"))
            .hint("Run `dispatch-core project list`, or `project add` the folder.")
    })
}

pub(super) fn find(conn: &Connection, key: &str) -> Result<Option<Project>, RpcError> {
    let mut by_path = None;
    if Path::new(key).is_absolute() {
        by_path = Path::new(key)
            .canonical()
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned));
    }
    let project = conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM projects WHERE id = ?1 OR name = ?1 OR path = ?1 OR path = ?2"
            ),
            (key, by_path),
            from_row,
        )
        .optional()?;
    Ok(project.map(Project::located))
}

fn add(w: &mut Write<'_>, path: &Path, name: &str) -> Result<Project, RpcError> {
    insert(w, path, name, None)
}

/// Register a project, here or linked to a home on another machine.
pub fn insert(
    w: &mut Write<'_>,
    path: &Path,
    name: &str,
    home: Option<Home>,
) -> Result<Project, RpcError> {
    let id = new_id(w.conn())?;
    insert_as(w, id, path, name, home)
}

/// The same, under an id another core made: a project keeps its id when it
/// moves.
pub fn insert_as(
    w: &mut Write<'_>,
    id: String,
    path: &Path,
    name: &str,
    home: Option<Home>,
) -> Result<Project, RpcError> {
    let path = path_text(path)?;
    if let Some(existing) = find(w.conn(), &path)? {
        return Err(
            RpcError::conflict(format!("{path} is already project `{}`", existing.name))
                .hint("Run `dispatch-core project list`."),
        );
    }
    if let Some(existing) = find(w.conn(), name)? {
        return Err(RpcError::conflict(format!(
            "a project is already named `{name}` ({})",
            existing.path
        ))
        .hint("Pass --name to choose another."));
    }
    let project = Project {
        id,
        name: name.to_owned(),
        path,
        added_at_ms: kernel::now_ms(),
        home,
        repo: None,
        subdir: None,
        parent: None,
    }
    .located();
    w.conn().execute(
        "INSERT INTO projects (id, name, path, added_at_ms, home_machine, home_project)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (
            &project.id,
            &project.name,
            &project.path,
            project.added_at_ms,
            project.home.as_ref().map(|h| &h.machine),
            project.home.as_ref().map(|h| &h.project),
        ),
    )?;
    w.emit(
        "project.added",
        &ProjectAdded {
            project: project.clone(),
        },
    )?;
    Ok(project)
}

fn remove(w: &mut Write<'_>, key: &str) -> Result<Project, RpcError> {
    let project = find(w.conn(), key)?.ok_or_else(|| {
        RpcError::not_found(format!("no project `{key}`")).hint("Run `dispatch-core project list`.")
    })?;
    w.conn()
        .execute("DELETE FROM projects WHERE id = ?1", [&project.id])?;
    super::project_parent::lift_children(w, &project.id)?;
    // Its tasks stay in its folder, but its open follow-ups have nowhere
    // left to go: drop them.
    super::followup::drop_for_project(w, &[&project.id, &project.name, &project.path])?;
    w.emit(
        "project.removed",
        &ProjectRemoved {
            id: project.id.clone(),
        },
    )?;
    Ok(project)
}

/// Whether `id` is a project id a core makes (`p-` and hex), so it is safe
/// as a file name.
pub fn is_project_id(id: &str) -> bool {
    id.strip_prefix("p-")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// `p-` and six hex digits, from SQLite's random source, retried on the
/// rare clash.
fn new_id(conn: &Connection) -> Result<String, RpcError> {
    loop {
        let id: String =
            conn.query_row("SELECT 'p-' || lower(hex(randomblob(3)))", [], |r| r.get(0))?;
        if find(conn, &id)?.is_none() {
            return Ok(id);
        }
    }
}

fn render_one(v: &Value) -> String {
    format!(
        "{}  {}  {}",
        v["id"].as_str().unwrap_or(""),
        v["name"].as_str().unwrap_or(""),
        v["path"].as_str().unwrap_or("")
    )
}

fn render_added(v: &Value) -> String {
    match v["notice"].as_str() {
        Some(notice) => format!("{}\n\n{notice}", render_one(v)),
        None => render_one(v),
    }
}

fn render_list(v: &Value) -> String {
    let projects = v["projects"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if projects.is_empty() {
        return "No projects. Add one with `dispatch-core project add <path>`.".into();
    }
    let width = projects
        .iter()
        .map(|p| p["name"].as_str().unwrap_or("").len())
        .max()
        .unwrap_or(0);
    projects
        .iter()
        .map(|p| {
            format!(
                "{}  {:<width$}  {}",
                p["id"].as_str().unwrap_or(""),
                p["name"].as_str().unwrap_or(""),
                p["path"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use terminals::platform::Canonical as _;

    use super::from_home;
    use kernel::events::EventConfig;
    use kernel::methods::{Caller, Transport};
    use kernel::rpc::ErrorKind;
    use kernel::{CoreInfo, Kernel};
    use serde_json::{Value, json};

    fn kernel() -> Kernel {
        let info = CoreInfo {
            name: "t".into(),
            version: "0".into(),
            session: "t".into(),
        };
        Kernel::in_memory(info, super::super::table(), EventConfig::default()).unwrap()
    }

    fn call(k: &Kernel, method: &str, params: Value) -> Result<Value, kernel::rpc::RpcError> {
        k.call(Caller::new(Transport::InProcess), method, params)
    }

    fn folder() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("proj-").tempdir().unwrap()
    }

    #[test]
    fn a_folder_may_start_from_home() {
        let home = || Some(PathBuf::from("/h"));
        assert_eq!(from_home("~/a/b", home()), Path::new("/h/a/b"));
        assert_eq!(from_home("~", home()), Path::new("/h"));
        assert_eq!(from_home("~bob/a", home()), Path::new("~bob/a"));
        assert_eq!(from_home("/x", home()), Path::new("/x"));
        assert_eq!(from_home("~/a", None), Path::new("~/a"));
    }

    #[test]
    fn add_names_the_project_after_its_folder_and_stores_the_real_path() {
        let k = kernel();
        let dir = folder();
        let mut added = call(&k, "project.add", json!({ "path": dir.path() })).unwrap();
        // A folder with no `.dispatch/config.yml` is told how to add one.
        assert!(added["notice"].is_string(), "{added:#}");
        added.as_object_mut().unwrap().remove("notice");
        let real = dir.path().canonical().unwrap();
        assert_eq!(added["path"], real.to_str().unwrap());
        assert_eq!(added["name"], real.file_name().unwrap().to_str().unwrap());
        assert!(added["id"].as_str().unwrap().starts_with("p-"));
        let list = call(&k, "project.list", json!({})).unwrap();
        assert_eq!(list["projects"], json!([added]));
    }

    #[test]
    fn a_path_or_name_can_be_registered_once() {
        let k = kernel();
        let (a, b) = (folder(), folder());
        call(
            &k,
            "project.add",
            json!({ "path": a.path(), "name": "app" }),
        )
        .unwrap();
        let again = call(
            &k,
            "project.add",
            json!({ "path": a.path(), "name": "other" }),
        );
        assert_eq!(again.unwrap_err().kind, ErrorKind::Conflict);
        let same_name = call(
            &k,
            "project.add",
            json!({ "path": b.path(), "name": "app" }),
        );
        assert_eq!(same_name.unwrap_err().kind, ErrorKind::Conflict);
    }

    #[test]
    fn add_refuses_relative_missing_and_non_folder_paths() {
        let k = kernel();
        for path in ["relative/dir", "/no/such/dir/anywhere"] {
            let err = call(&k, "project.add", json!({ "path": path })).unwrap_err();
            assert_eq!(err.kind, ErrorKind::InvalidParams, "{path}");
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        let err = call(&k, "project.add", json!({ "path": file.path() })).unwrap_err();
        assert!(err.message.contains("not a folder"), "{}", err.message);
    }

    #[test]
    fn remove_takes_an_id_a_name_or_a_path() {
        let k = kernel();
        for key in ["id", "name", "path"] {
            let dir = folder();
            let mut added = call(&k, "project.add", json!({ "path": dir.path() })).unwrap();
            added.as_object_mut().unwrap().remove("notice");
            let removed = call(&k, "project.remove", json!({ "project": added[key] })).unwrap();
            assert_eq!(removed, added, "by {key}");
        }
        let err = call(&k, "project.remove", json!({ "project": "nope" })).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
        assert_eq!(
            call(&k, "project.list", json!({})).unwrap()["projects"],
            json!([])
        );
    }

    #[test]
    fn a_refused_change_writes_no_event() {
        let k = kernel();
        let dir = folder();
        call(&k, "project.add", json!({ "path": dir.path() })).unwrap();
        let _ = call(&k, "project.add", json!({ "path": dir.path() }));
        let _ = call(&k, "project.remove", json!({ "project": "nope" }));
        assert_eq!(k.seq().unwrap(), 1);
    }
}
