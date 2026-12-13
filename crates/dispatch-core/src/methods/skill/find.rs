//! Every skill an agent here would load, found in the folders Claude Code
//! reads, and whether runs and the Overseer each get it.
//!
//! - User skills, `<config>/skills/*/SKILL.md`: both, since both start
//!   Claude Code as this OS user.
//! - Project skills: a run works in the repo, so Claude Code loads
//!   `.claude/skills` from the project's folder up to its repo's top. It
//!   never reads `.agents/skills`. The Overseer works outside every repo and
//!   gets one folder's copy (`overseer::skills`), `.agents/skills` included.
//! - Plugin skills, `<plugin>/skills/*/SKILL.md`, of each plugin
//!   `enabledPlugins` turns on: the user's settings for both, the project's
//!   `.claude/settings.json` (which wins) for runs only.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::front;
use crate::methods::overseer::skills as overseer;

/// Where a skill comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The person's own, in Claude Code's config folder.
    User,
    /// The project's repo.
    Project,
    /// A plugin Claude Code has enabled.
    Plugin,
}

/// One skill: what its SKILL.md's frontmatter says and who loads it. Never
/// its body.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    /// Its name as an agent calls it: the frontmatter's `name`, else its
    /// folder's; a plugin's is `<plugin>:<name>`.
    pub name: String,
    /// The frontmatter's `description`, absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: Source,
    /// The plugin it comes from, by its `name@marketplace` key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Its folder.
    pub path: String,
    /// Whether a Claude Code run in the project loads it.
    pub runs: bool,
    /// Whether the Overseer loads it.
    pub overseer: bool,
}

/// A project, as far as finding its skills goes.
#[derive(Debug, Clone)]
pub struct At {
    /// Its folder.
    pub path: PathBuf,
    /// Its repo's top level, when in one.
    pub repo: Option<PathBuf>,
}

/// The folders to look in.
#[derive(Debug, Clone)]
pub struct Places {
    /// Claude Code's config folder: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub config: PathBuf,
    pub project: Option<At>,
}

/// The bytes of a SKILL.md read for its frontmatter.
const HEAD: u64 = 64 * 1024;

/// Every skill in `places`, by source, then name.
pub fn skills(places: &Places) -> Vec<Skill> {
    let mut out = folder(
        &places.config.join("skills"),
        Source::User,
        None,
        true,
        true,
    );
    if let Some(at) = &places.project {
        out.extend(project(at));
    }
    out.extend(plugins(places));
    out.sort_by(|a, b| (a.source, &a.name, &a.path).cmp(&(b.source, &b.name, &b.path)));
    out
}

/// A project's skills: `.claude/skills` from its folder up to its repo's
/// top for runs, and the one folder the Overseer copies.
fn project(at: &At) -> Vec<Skill> {
    let path = at.path.to_string_lossy();
    let repo = at.repo.as_ref().map(|r| r.to_string_lossy().into_owned());
    let subdir = at.repo.as_ref().is_some_and(|r| *r != at.path);
    let copied = overseer::source(Path::new(&overseer::folder(&path, repo.as_deref(), subdir)));
    let mut dirs = vec![at.path.clone()];
    if let Some(repo) = &at.repo {
        let mut dir = at.path.as_path();
        while dir != repo.as_path() {
            match dir.parent() {
                Some(up) if up.starts_with(repo) => dir = up,
                _ => break,
            }
            dirs.push(dir.to_path_buf());
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        for (sub, runs) in [(".claude/skills", true), (".agents/skills", false)] {
            let skills = dir.join(sub);
            let overseer = copied.as_ref() == Some(&skills);
            out.extend(folder(&skills, Source::Project, None, runs, overseer));
        }
    }
    out
}

/// The skills of each plugin enabled for runs or the Overseer.
fn plugins(places: &Places) -> Vec<Skill> {
    let user = enabled(&places.config.join("settings.json"));
    let project = places
        .project
        .as_ref()
        .map(|at| enabled(&at.path.join(".claude/settings.json")))
        .unwrap_or_default();
    let installed = installed(&places.config.join("plugins/installed_plugins.json"));
    let keys: BTreeSet<&String> = user.keys().chain(project.keys()).collect();
    let mut out = Vec::new();
    for key in keys {
        let runs = project.get(key).or(user.get(key)) == Some(&true);
        let overseer = user.get(key) == Some(&true);
        let Some(root) = installed.get(key).filter(|_| runs || overseer) else {
            continue;
        };
        out.extend(folder(
            &root.join("skills"),
            Source::Plugin,
            Some(key),
            runs,
            overseer,
        ));
    }
    out
}

/// A settings file's `enabledPlugins`: each plugin key and whether it is on.
fn enabled(settings: &Path) -> BTreeMap<String, bool> {
    let json = read_json(settings);
    let Some(map) = json["enabledPlugins"].as_object() else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_bool()?)))
        .collect()
}

/// Each installed plugin's folder, by key: a user-scope install if there is
/// one, else the first listed (version 1 lists one object per key).
fn installed(file: &Path) -> BTreeMap<String, PathBuf> {
    let json = read_json(file);
    let Some(map) = json["plugins"].as_object() else {
        return BTreeMap::new();
    };
    let path = |v: &Value| v["installPath"].as_str().map(PathBuf::from);
    map.iter()
        .filter_map(|(key, v)| {
            let found = match v.as_array() {
                Some(list) => list
                    .iter()
                    .find(|e| e["scope"] == "user")
                    .or(list.first())
                    .and_then(path),
                None => path(v),
            };
            Some((key.clone(), found?))
        })
        .collect()
}

fn read_json(file: &Path) -> Value {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// The skills in one skills folder: each child folder (links followed)
/// holding a SKILL.md.
fn folder(
    dir: &Path,
    source: Source,
    plugin: Option<&str>,
    runs: bool,
    overseer: bool,
) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(head) = head(&path.join("SKILL.md")) else {
            continue;
        };
        let front = front::read(&head);
        let name = front
            .name
            .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
        let name = match plugin {
            Some(key) => format!("{}:{name}", key.split('@').next().unwrap_or(key)),
            None => name,
        };
        out.push(Skill {
            name,
            description: front.description,
            source,
            plugin: plugin.map(str::to_owned),
            path: path.to_string_lossy().into_owned(),
            runs,
            overseer,
        });
    }
    out
}

/// The start of a file, enough for its frontmatter; `None` when it is not
/// a readable file.
fn head(file: &Path) -> Option<String> {
    if !std::fs::metadata(file).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(HEAD)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
