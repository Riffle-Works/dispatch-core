//! What the Overseer may do besides its Dispatch tools: read a file inside
//! one of this core's project folders, to plan (`overseer_files` lists what
//! there is to read). It never runs a command, edits a file or searches
//! the disk, and a built-in tool never holds it on a person: anything else
//! is refused at once, in words that tell it why, so it never sits waiting
//! on an approval nobody sees.

use std::path::{Path, PathBuf};

use runner::policy::{Stage, runs_shell, writes_files};
use serde_json::Value;

use super::words::one_line;

/// What every refusal says.
pub const REFUSED: &str =
    "You work through your Dispatch tools; ask your person if you need something else.";

/// Built-in tools refused even where Claude Code would not ask: they walk
/// folders recursively, where a symlink inside a project leads out of it.
const SEARCH_TOOLS: &[&str] = &["Glob", "Grep", "LS"];

/// The Overseer's own rule for a tool call, before the runner's policy:
/// `Some(Ok)` to allow it, `Some(Err)` to refuse it with that reason, and
/// `None` for a Dispatch tool off the allow list, which the policy decides
/// (it may ask the person, in Needs you), or a built-in that asks no one
/// (`ToolSearch`). `folders` are the projects' folders, symlinks resolved.
pub fn rule(
    tool: &str,
    input: &Value,
    stage: Stage,
    folders: &[PathBuf],
) -> Option<Result<(), String>> {
    if tool == "Read" {
        return Some(readable(input, folders));
    }
    if runs_shell(tool)
        || writes_files(tool)
        || SEARCH_TOOLS.contains(&tool)
        || runner::claude::OVERSEER_DENIED.contains(&tool)
    {
        return Some(Err(REFUSED.to_owned()));
    }
    if stage == Stage::Approval && !tool.starts_with("mcp__dispatch__") {
        return Some(Err(REFUSED.to_owned()));
    }
    None
}

/// Whether a `Read` names one file inside a project's folder: `file_path`
/// absolute, resolved through symlinks to a regular file under a folder.
fn readable(input: &Value, folders: &[PathBuf]) -> Result<(), String> {
    let Some(path) = input["file_path"].as_str() else {
        return Err(format!(
            "{REFUSED} Read needs `file_path`: an absolute path inside one of your projects' \
             folders."
        ));
    };
    let real = Path::new(path)
        .is_absolute()
        .then(|| terminals::platform::canonical(path).ok())
        .flatten()
        .filter(|real| real.is_file());
    match real {
        Some(real) if folders.iter().any(|f| real.starts_with(f)) => Ok(()),
        _ => Err(format!(
            "{REFUSED} Read reads only files inside your projects' folders \
             (`overseer_files` lists them), and {} is not one.",
            one_line(path, 200)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use terminals::platform::Canonical as _;

    /// A tool it is not offered is refused too, should an agent call it.
    #[test]
    fn every_tool_the_overseer_is_not_offered_is_refused() {
        for tool in runner::claude::OVERSEER_DENIED {
            for stage in [Stage::Hook, Stage::Approval] {
                assert_eq!(
                    rule(tool, &json!({}), stage, &[]),
                    Some(Err(REFUSED.to_owned())),
                    "{tool}"
                );
            }
        }
    }

    /// A project folder, a sibling whose name starts the same, and a
    /// secret outside both.
    struct Tree {
        _dir: tempfile::TempDir,
        project: PathBuf,
        sibling: PathBuf,
    }

    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonical().unwrap();
        let project = root.join("pocket-weather");
        let sibling = root.join("pocket-weather-secrets");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(sibling.join("key"), "secret").unwrap();
        crate::platform::symlink(sibling.join("key"), project.join("src/link")).unwrap();
        crate::platform::symlink(&sibling, project.join("out")).unwrap();
        Tree {
            _dir: dir,
            project,
            sibling,
        }
    }

    fn decide(t: &Tree, tool: &str, input: &Value) -> Option<Result<(), String>> {
        rule(tool, input, Stage::Hook, std::slice::from_ref(&t.project))
    }

    fn at(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn a_read_of_a_file_inside_a_project_is_allowed() {
        let t = tree();
        let main = at(&t.project.join("src/main.rs"));
        assert_eq!(
            decide(&t, "Read", &json!({ "file_path": main })),
            Some(Ok(()))
        );
        let dotted = at(&t.project.join("src/../src/main.rs"));
        assert_eq!(
            decide(&t, "Read", &json!({ "file_path": dotted })),
            Some(Ok(()))
        );
    }

    #[test]
    fn near_misses_are_refused() {
        let t = tree();
        let p = &t.project;
        for path in [
            at(&p.join("../pocket-weather-secrets/key")),
            at(&t.sibling.join("key")),
            at(&p.join("src/link")),
            at(&p.join("out/key")),
            at(&p.join("missing.rs")),
            at(&p.join("src")),
            "src/main.rs".to_owned(),
            "/etc/hosts".to_owned(),
        ] {
            let got = decide(&t, "Read", &json!({ "file_path": path }));
            let why = got.and_then(Result::err).unwrap_or_default();
            assert!(why.starts_with(REFUSED), "{path}: {why}");
        }
        assert!(matches!(decide(&t, "Read", &json!({})), Some(Err(_))));
    }

    #[test]
    fn commands_edits_searches_and_other_tools_are_refused_without_asking() {
        let t = tree();
        let inside = json!({ "file_path": at(&t.project.join("a.rs")), "content": "",
                             "path": at(&t.project), "pattern": "*" });
        for tool in [
            "Bash",
            "Write",
            "Edit",
            "MultiEdit",
            "NotebookEdit",
            "Glob",
            "Grep",
            "LS",
        ] {
            assert_eq!(
                decide(&t, tool, &inside),
                Some(Err(REFUSED.to_owned())),
                "{tool}"
            );
        }
        let ask = |tool| rule(tool, &json!({}), Stage::Approval, &[]);
        for tool in ["WebFetch", "codex.commandExecution", "mcp__other__x"] {
            assert_eq!(ask(tool), Some(Err(REFUSED.to_owned())), "{tool}");
        }
        assert_eq!(ask("mcp__dispatch__task_comment"), None, "the policy asks");
        assert_eq!(decide(&t, "ToolSearch", &json!({})), None, "no opinion");
    }
}
