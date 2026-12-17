//! `project.scripts`: the commands a person would run in a project, read
//! from its folder and its workspace members' folders. Nothing runs here;
//! a client runs an entry's `command` in its `cwd` with `terminal.run`.

mod parse;

use std::path::{Path, PathBuf};

use kernel::methods::{MethodTable, method};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use parse::Manager;

/// `word` quoted for the shell `terminal.run` uses here; `None` when it
/// cannot be typed there safely, and its entry is left out.
fn word(word: &str) -> Option<String> {
    parse::shell_word(word, crate::platform::SHELL)
}

/// The kind of file an entry was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// A `scripts` entry in a package.json.
    Package,
    /// A justfile recipe.
    Just,
    /// A Makefile target.
    Make,
    /// A mise task, from its config or its task folder.
    Mise,
    /// A task in a moon.yml.
    Moon,
    /// An executable file in `scripts/` or `bin/`.
    File,
}

/// One command a project offers.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    /// Its name in its file, such as `build` or `deploy.sh`.
    pub name: String,
    /// The shell command line that runs it, for `terminal.run`'s `command`.
    pub command: String,
    /// The folder to run it in, absolute.
    pub cwd: String,
    /// The kind of file it came from.
    pub source: Source,
    /// That file, relative to the project's folder.
    pub file: String,
    /// What it stands for, as its file writes it, when that is a command
    /// (a package script's line, a mise `run`, a moon command).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ScriptsParams {
    /// The project's id, name or folder.
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Scripts {
    /// The project's folder.
    path: String,
    /// Its own folder's commands first, then each workspace member's, in
    /// folder order.
    scripts: Vec<Script>,
}

pub fn register(table: &mut MethodTable) {
    table.add(
        method(
            "project.scripts",
            "The commands a person would run in a project: package.json scripts (run with the \
             package manager its lockfile names), justfile recipes, Makefile targets, mise and \
             moon tasks, and executable files in `scripts/` and `bin/`. Each workspace member \
             lists its own. Nothing is run: pass an entry's `command` and `cwd` to \
             `terminal.run`.",
            |ctx, p: ScriptsParams| {
                let project = ctx
                    .kernel
                    .read(|conn| super::project::resolve(conn, &p.project))?;
                let root = PathBuf::from(&project.path);
                let top = project.repo.as_ref().map_or(root.clone(), PathBuf::from);
                Ok(Scripts {
                    scripts: scripts(&root, &top),
                    path: project.path,
                })
            },
        )
        .positional(&["project"])
        .render(render),
    );
}

/// Every command in `root` and its workspace members. Lockfiles are looked
/// for from each package's folder up to `top`, the repo's top level.
pub fn scripts(root: &Path, top: &Path) -> Vec<Script> {
    let mut folders = vec![root.to_path_buf()];
    for member in super::repo::members(root, &[]) {
        let dir = PathBuf::from(member.path);
        if !folders.contains(&dir) {
            folders.push(dir);
        }
    }
    let mut out = Vec::new();
    for dir in &folders {
        let at = Folder { root, top, dir };
        at.package(&mut out);
        at.just(&mut out);
        at.make(&mut out);
        at.mise(&mut out);
        at.moon(&mut out);
        for sub in ["scripts", "bin"] {
            for name in executables(dir, sub) {
                let file = format!("{sub}/{name}");
                let command = parse::local_program(&file, crate::platform::SHELL);
                at.entry(&mut out, Source::File, name, &file, None, command);
            }
        }
    }
    out
}

/// One folder being read, and the project around it.
struct Folder<'a> {
    root: &'a Path,
    top: &'a Path,
    dir: &'a Path,
}

impl Folder<'_> {
    /// `file`'s text, when the folders on the way are not symlinks and it
    /// is a regular file `manifest::read` takes.
    fn read(&self, file: &str) -> Option<String> {
        let file = Path::new(file);
        let folder = file.parent().and_then(Path::to_str).unwrap_or("");
        super::manifest::read(&unlinked(self.dir, folder)?.join(file.file_name()?))
    }

    /// The first of `files` in this folder, with its text. Names are
    /// matched exactly, so a case-insensitive disk still names the file
    /// that is there.
    fn first(&self, files: &[&'static str]) -> Option<(&'static str, String)> {
        let names: Vec<String> = std::fs::read_dir(self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files
            .iter()
            .filter(|f| names.iter().any(|n| n == *f))
            .find_map(|f| Some((*f, self.read(f)?)))
    }

    fn entry(
        &self,
        out: &mut Vec<Script>,
        source: Source,
        name: String,
        file: &str,
        body: Option<String>,
        command: Option<String>,
    ) {
        let Some(command) = command else {
            return;
        };
        // A client types `command` into a terminal, where a newline, ESC or
        // any other control character acts instead of being text.
        // A name starting with `-` would be taken as an option
        // (`npm run --foo`, `make --foo`).
        if name.starts_with('-')
            || [&name, &command]
                .iter()
                .any(|s| s.chars().any(char::is_control))
        {
            return;
        }
        let file = self.dir.join(file);
        let file = file.strip_prefix(self.root).map_or_else(
            |_| file.to_string_lossy().into_owned(),
            |f| f.to_string_lossy().replace('\\', "/"),
        );
        out.push(Script {
            name,
            command,
            cwd: self.dir.to_string_lossy().into_owned(),
            source,
            file,
            body,
        });
    }

    fn package(&self, out: &mut Vec<Script>) {
        let Some(text) = self.read("package.json") else {
            return;
        };
        let manager = self.manager(&text);
        for (name, body) in parse::package_scripts(&text) {
            let command = word(&name).map(|w| format!("{} run {w}", manager.program()));
            self.entry(
                out,
                Source::Package,
                name,
                "package.json",
                Some(body),
                command,
            );
        }
    }

    /// The manager of the package in this folder: the nearest lockfile from
    /// here up to the repo's top, else its `packageManager`, else npm.
    fn manager(&self, package_json: &str) -> Manager {
        let mut dir = Some(self.dir);
        while let Some(d) = dir {
            if let Some(found) = parse::LOCKFILES
                .iter()
                .find(|f| d.join(f).is_file())
                .and_then(|f| parse::lockfile(f))
            {
                return found;
            }
            if d == self.top || !d.starts_with(self.top) {
                break;
            }
            dir = d.parent();
        }
        parse::declared_manager(package_json).unwrap_or(Manager::Npm)
    }

    fn just(&self, out: &mut Vec<Script>) {
        let Some((file, text)) = self.first(&["justfile", "Justfile", ".justfile"]) else {
            return;
        };
        for name in parse::just_recipes(&text) {
            let command = word(&name).map(|w| format!("just {w}"));
            self.entry(out, Source::Just, name, file, None, command);
        }
    }

    fn make(&self, out: &mut Vec<Script>) {
        let Some((file, text)) = self.first(&["GNUmakefile", "makefile", "Makefile"]) else {
            return;
        };
        for name in parse::make_targets(&text) {
            let command = word(&name).map(|w| format!("make {w}"));
            self.entry(out, Source::Make, name, file, None, command);
        }
    }

    fn mise(&self, out: &mut Vec<Script>) {
        let configs = [
            "mise.toml",
            ".mise.toml",
            "mise/config.toml",
            ".mise/config.toml",
            ".config/mise.toml",
        ];
        let mut seen: Vec<String> = Vec::new();
        let mut add = |out: &mut Vec<Script>, name: String, file: &str, body| {
            if seen.contains(&name) {
                return;
            }
            seen.push(name.clone());
            let command = word(&name).map(|w| format!("mise run {w}"));
            self.entry(out, Source::Mise, name, file, body, command);
        };
        for file in configs {
            for (name, body) in self
                .read(file)
                .map(|t| parse::mise_tasks(&t))
                .unwrap_or_default()
            {
                add(out, name, file, body);
            }
        }
        for folder in ["mise-tasks", ".mise-tasks", "mise/tasks", ".mise/tasks"] {
            for name in executables(self.dir, folder) {
                let file = format!("{folder}/{name}");
                add(out, name, &file, None);
            }
        }
    }

    fn moon(&self, out: &mut Vec<Script>) {
        let Some((file, text)) = self.first(&["moon.yml", "moon.yaml"]) else {
            return;
        };
        for (name, body) in parse::moon_tasks(&text) {
            let command = word(&name).map(|w| format!("moon run {w}"));
            self.entry(out, Source::Moon, name, file, body, command);
        }
    }
}

/// `file` (relative) under `dir`, when neither it nor a folder between
/// them is a symlink: a link could point anywhere on the machine.
fn unlinked(dir: &Path, file: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    for part in Path::new(file).components() {
        path.push(part);
        if std::fs::symlink_metadata(&path)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return None;
        }
    }
    Some(path)
}

/// The files in `folder` under `dir` (not below it) that may be run, by
/// name, in name order. Hidden files and symlinks are left out, and so is
/// the whole folder when it is a symlink.
fn executables(dir: &Path, folder: &str) -> Vec<String> {
    let Some(folder) = unlinked(dir, folder) else {
        return Vec::new();
    };
    let mut out: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()))
        .filter(|e| crate::platform::is_executable(&e.path()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    out.sort();
    out
}

fn render(v: &Value) -> String {
    let scripts = v["scripts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if scripts.is_empty() {
        return "No scripts found in this project's folder.".into();
    }
    let width = scripts
        .iter()
        .map(|s| s["command"].as_str().unwrap_or("").len())
        .max()
        .unwrap_or(0);
    scripts
        .iter()
        .map(|s| {
            format!(
                "{:<width$}  {}",
                s["command"].as_str().unwrap_or(""),
                s["file"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
