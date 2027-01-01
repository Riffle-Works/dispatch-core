//! Projects inside repos: where a project's git repo is, and the workspace
//! members a monorepo declares, so one repo can hold several projects
//! (`apps/web`, `packages/core`), each with its own board and Overseer.

use std::path::{Path, PathBuf};
use terminals::platform::Canonical as _;

use kernel::methods::{MethodTable, method};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The git repo a folder is in: its top level, and the folder relative to
/// it (none at the top level). Found by looking up for `.git`, a folder or
/// (in a linked worktree) a file. `None` outside any repo.
pub fn locate(path: &Path) -> Option<(String, Option<String>)> {
    let mut dir = path;
    loop {
        if dir.join(".git").exists() {
            let sub = path
                .strip_prefix(dir)
                .ok()
                .map(|s| s.to_string_lossy().replace('\\', "/"))
                .filter(|s| !s.is_empty());
            return Some((dir.to_string_lossy().into_owned(), sub));
        }
        dir = dir.parent()?;
    }
}

/// A path a project in folder `subdir` of its repo names (relative to that
/// folder, `../` allowed) as a path relative to the repo.
pub fn in_repo(subdir: Option<&str>, path: &str) -> String {
    let mut parts: Vec<&str> = subdir
        .map(|s| s.split('/').filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// Where a manifest's member patterns came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Pnpm,
    Npm,
    Cargo,
    Moon,
}

/// The member patterns each manifest at a repo's top level declares, from
/// the manifests' text (`None` for a file not there).
pub fn patterns(
    pnpm: Option<&str>,
    package_json: Option<&str>,
    cargo: Option<&str>,
    moon: Option<&str>,
) -> Vec<(Tool, String)> {
    let mut out = Vec::new();
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    };
    if let Some(v) = pnpm.and_then(|t| serde_norway::from_str::<Value>(t).ok()) {
        out.extend(strings(&v["packages"]).into_iter().map(|p| (Tool::Pnpm, p)));
    }
    if let Some(v) = package_json.and_then(|t| serde_json::from_str::<Value>(t).ok()) {
        let w = &v["workspaces"];
        let list = if w.is_array() {
            strings(w)
        } else {
            strings(&w["packages"])
        };
        out.extend(list.into_iter().map(|p| (Tool::Npm, p)));
    }
    if let Some(doc) = cargo.and_then(|t| t.parse::<toml_edit::DocumentMut>().ok()) {
        let members = doc
            .get("workspace")
            .and_then(|w| w.get("members"))
            .and_then(|m| m.as_array());
        for m in members.into_iter().flatten() {
            if let Some(s) = m.as_str() {
                out.push((Tool::Cargo, s.to_owned()));
            }
        }
    }
    if let Some(v) = moon.and_then(|t| serde_norway::from_str::<Value>(t).ok()) {
        let p = &v["projects"];
        let mut list = strings(p);
        list.extend(strings(&p["globs"]));
        for map in [p.as_object(), p["sources"].as_object()]
            .into_iter()
            .flatten()
        {
            list.extend(map.values().filter_map(|s| s.as_str().map(str::to_owned)));
        }
        out.extend(list.into_iter().map(|p| (Tool::Moon, p)));
    }
    out.retain(|(_, p)| !p.starts_with('!') && !p.trim().is_empty());
    out
}

/// The folders a member pattern names under `root`: a plain path, or one
/// whose last part is `*` (`**` counts as `*`). Each must be a folder.
fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
    let pattern = pattern.replace("**", "*");
    match pattern.rsplit_once('/') {
        _ if !pattern.contains('*') => {
            let p = root.join(&pattern);
            if p.is_dir() { vec![p] } else { Vec::new() }
        }
        Some((parent, "*")) if !parent.contains('*') => children(&root.join(parent)),
        None if pattern == "*" => children(root),
        _ => Vec::new(),
    }
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    out.sort();
    out
}

/// One workspace member, as `project.workspaces` lists it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    /// Its folder, absolute.
    pub path: String,
    /// Its folder relative to the repo, such as `apps/web`.
    pub subdir: String,
    /// The folder's name, a project name to start from.
    pub name: String,
    /// Which manifests list it.
    pub tools: Vec<Tool>,
    /// The project it already is, by id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Workspaces {
    /// The repo's top level; the folder itself when it is in no repo.
    root: String,
    /// The folder given, relative to `root`; none at the top level.
    #[serde(skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
    /// The repo's own project, when its top level is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    /// Every member its workspace manifests declare, in folder order.
    members: Vec<Member>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WorkspacesParams {
    /// A folder: the repo's top level or any folder inside it.
    path: String,
}

fn read(root: &Path, file: &str) -> Option<String> {
    super::manifest::read(&root.join(file))
}

/// The members a repo's manifests declare, each with the project it is.
/// Only folders inside `root` count: a pattern naming `../elsewhere`, an
/// absolute path or a symlink out of `root` names no member.
pub fn members(root: &Path, projects: &[(String, String)]) -> Vec<Member> {
    let Ok(root) = root.canonical() else {
        return Vec::new();
    };
    let root = root.as_path();
    let found = patterns(
        read(root, "pnpm-workspace.yaml").as_deref(),
        read(root, "package.json").as_deref(),
        read(root, "Cargo.toml").as_deref(),
        read(root, ".moon/workspace.yml").as_deref(),
    );
    let mut out: Vec<Member> = Vec::new();
    for (tool, pattern) in found {
        for dir in expand(root, &pattern) {
            let Ok(dir) = dir.canonical() else {
                continue;
            };
            if !dir.starts_with(root) {
                continue;
            }
            let path = dir.to_string_lossy().into_owned();
            if let Some(m) = out.iter_mut().find(|m| m.path == path) {
                if !m.tools.contains(&tool) {
                    m.tools.push(tool);
                }
                continue;
            }
            let subdir = dir
                .strip_prefix(root)
                .map(|s| s.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            out.push(Member {
                name: dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                project: projects
                    .iter()
                    .find(|(_, p)| *p == path)
                    .map(|(id, _)| id.clone()),
                path,
                subdir,
                tools: vec![tool],
            });
        }
    }
    out.sort_by(|a, b| a.subdir.cmp(&b.subdir));
    out
}

fn workspaces(conn: &Connection, p: &WorkspacesParams) -> Result<Workspaces, RpcError> {
    let path = super::project::canonical_dir(&p.path)?;
    let (root, subdir) =
        locate(&path).unwrap_or_else(|| (path.to_string_lossy().into_owned(), None));
    let projects: Vec<(String, String)> = super::project::all(conn)?
        .into_iter()
        .map(|p| (p.id, p.path))
        .collect();
    let project = projects
        .iter()
        .find(|(_, p)| *p == root)
        .map(|(id, _)| id.clone());
    Ok(Workspaces {
        members: members(Path::new(&root), &projects),
        root,
        subdir,
        project,
    })
}

pub fn register(table: &mut MethodTable) {
    table.add(
        method(
            "project.workspaces",
            "The workspace members a repo declares (pnpm, npm or bun, cargo, moon), so each \
             can be added as its own project: one repo, one checkout and worktree pool, a \
             board and Overseer each.",
            |ctx, p: WorkspacesParams| ctx.kernel.read(|conn| workspaces(conn, &p)),
        )
        .positional(&["path"])
        .paths(&["path"]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_from_a_subfolder_is_named_from_the_repo() {
        assert_eq!(in_repo(None, "src/a.rs"), "src/a.rs");
        assert_eq!(in_repo(Some("apps/web"), "src/a.ts"), "apps/web/src/a.ts");
        assert_eq!(in_repo(Some("apps/web"), "../../packages/x"), "packages/x");
    }

    #[test]
    fn every_manifest_kind_gives_its_member_patterns() {
        let got = patterns(
            Some("packages:\n  - 'apps/*'\n  - '!apps/old'\n"),
            Some(r#"{"workspaces": {"packages": ["tools/cli"]}}"#),
            Some("[workspace]\nmembers = [\"crates/*\"]\n"),
            Some("projects:\n  web: apps/web\n  core: 'packages/core'\n"),
        );
        assert_eq!(
            got,
            vec![
                (Tool::Pnpm, "apps/*".to_owned()),
                (Tool::Npm, "tools/cli".to_owned()),
                (Tool::Cargo, "crates/*".to_owned()),
                (Tool::Moon, "apps/web".to_owned()),
                (Tool::Moon, "packages/core".to_owned()),
            ]
        );
        let globs = patterns(
            None,
            Some(r#"{"workspaces": ["a"]}"#),
            None,
            Some("projects: ['b/*']"),
        );
        assert_eq!(
            globs,
            vec![(Tool::Npm, "a".into()), (Tool::Moon, "b/*".into())]
        );
        assert_eq!(
            patterns(Some("not: [yaml"), Some("{"), Some("[["), None),
            Vec::<(Tool, String)>::new()
        );
    }

    #[test]
    fn members_expand_globs_merge_tools_and_know_their_projects() {
        let dir = std::env::temp_dir().join(format!("dispatch-ws-{}", kernel::random_hex(4)));
        for d in [
            ".git",
            "apps/web",
            "apps/site",
            "apps/.cache",
            "crates/core",
        ] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let root = dir.canonical().unwrap();
        std::fs::write(root.join("pnpm-workspace.yaml"), "packages: ['apps/*']").unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = ['crates/core']",
        )
        .unwrap();
        std::fs::create_dir_all(root.join(".moon")).unwrap();
        std::fs::write(root.join(".moon/workspace.yml"), "projects: ['apps/web']").unwrap();
        let web = root.join("apps").join("web");
        let web = web.to_string_lossy().into_owned();
        let got = members(&root, &[("p-1".into(), web.clone())]);
        let names: Vec<_> = got.iter().map(|m| m.subdir.as_str()).collect();
        assert_eq!(
            names,
            ["apps/site", "apps/web", "crates/core"],
            "hidden folders are skipped"
        );
        assert_eq!(got[1].tools, [Tool::Pnpm, Tool::Moon]);
        assert_eq!(got[1].project.as_deref(), Some("p-1"));
        assert_eq!(got[1].name, "web");
        assert_eq!(
            locate(&root.join("apps/web")),
            Some((root.to_string_lossy().into_owned(), Some("apps/web".into())))
        );
        assert_eq!(
            locate(&root),
            Some((root.to_string_lossy().into_owned(), None))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn members_outside_the_root_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonical().unwrap();
        for d in ["repo/apps/web", "outside", "elsewhere"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let root = base.join("repo");
        crate::platform::symlink(base.join("elsewhere"), root.join("apps/link")).unwrap();
        let absolute = base.join("outside").to_string_lossy().replace('\\', "/");
        std::fs::write(
            root.join("package.json"),
            format!(r#"{{"workspaces": ["../outside", "{absolute}", "apps/*"]}}"#),
        )
        .unwrap();
        let got: Vec<String> = members(&root, &[]).into_iter().map(|m| m.subdir).collect();
        assert_eq!(got, ["apps/web"]);
    }
}
