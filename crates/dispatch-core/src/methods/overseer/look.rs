//! What the Overseer may do besides its Dispatch tools: read code inside
//! one of this core's project folders, to plan. It never runs a command or
//! edits a file, and a built-in tool never holds it on a person: anything
//! else is refused at once, in words that tell it why, so it never sits
//! waiting on an approval nobody sees.

use std::path::{Path, PathBuf};

use runner::policy::{Stage, runs_shell, writes_files};
use serde_json::Value;

use super::words::one_line;

/// What every refusal says.
pub const REFUSED: &str =
    "You work through your Dispatch tools; ask your person if you need something else.";

/// Claude Code's read-only tools, allowed inside a project's folder.
pub const READ_TOOLS: &[&str] = &["Read", "Glob", "Grep", "LS"];

/// The Overseer's own rule for a tool call, before the runner's policy:
/// `Some(Ok)` to allow it, `Some(Err)` to refuse it with that reason, and
/// `None` for a Dispatch tool off the allow list, which the policy decides
/// (it may ask the person, in Needs you). `folders` are the projects'
/// folders, symlinks resolved.
pub fn rule(
    tool: &str,
    input: &Value,
    stage: Stage,
    folders: &[PathBuf],
) -> Option<Result<(), String>> {
    if READ_TOOLS.contains(&tool) {
        return Some(readable(tool, input, folders));
    }
    if runs_shell(tool) || writes_files(tool) {
        return Some(Err(REFUSED.to_owned()));
    }
    if stage == Stage::Approval && !tool.starts_with("mcp__dispatch__") {
        return Some(Err(REFUSED.to_owned()));
    }
    None
}

fn refused(why: &str) -> String {
    format!("{REFUSED} {why}")
}

/// A pattern that names no folder of its own: relative, never climbing out.
fn stays_put(pattern: &str) -> bool {
    !Path::new(pattern).is_absolute() && !pattern.split(['/', '\\']).any(|part| part == "..")
}

/// Whether a read tool's every path lies inside a project's folder: the
/// path it names (required, absolute, existing) resolved through symlinks,
/// and a glob that stays under it.
fn readable(tool: &str, input: &Value, folders: &[PathBuf]) -> Result<(), String> {
    let key = if tool == "Read" { "file_path" } else { "path" };
    let Some(path) = input[key].as_str() else {
        return Err(refused(&format!(
            "{tool} needs `{key}`: an absolute path inside one of your projects' folders."
        )));
    };
    for glob in ["pattern", "glob"] {
        let named = (tool == "Glob" && glob == "pattern") || (tool == "Grep" && glob == "glob");
        if let Some(g) = input[glob].as_str().filter(|_| named)
            && !stays_put(g)
        {
            return Err(refused(&format!(
                "{tool}'s `{glob}` must be relative to `{key}`, without `..`."
            )));
        }
    }
    let shown = one_line(path, 200);
    let real = Path::new(path)
        .is_absolute()
        .then(|| std::fs::canonicalize(path).ok())
        .flatten();
    match real {
        Some(real) if folders.iter().any(|f| real.starts_with(f)) => Ok(()),
        _ => Err(refused(&format!(
            "{tool} reads only inside your projects' folders, and {shown} is not in one."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A project folder, a sibling whose name starts the same, and a
    /// secret outside both.
    struct Tree {
        _dir: tempfile::TempDir,
        project: PathBuf,
        sibling: PathBuf,
    }

    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("pocket-weather");
        let sibling = root.join("pocket-weather-secrets");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(sibling.join("key"), "secret").unwrap();
        std::os::unix::fs::symlink(sibling.join("key"), project.join("src/link")).unwrap();
        std::os::unix::fs::symlink(&sibling, project.join("out")).unwrap();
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
    fn reads_inside_a_project_are_allowed() {
        let t = tree();
        let main = at(&t.project.join("src/main.rs"));
        assert_eq!(
            decide(&t, "Read", &json!({ "file_path": main })),
            Some(Ok(()))
        );
        let src = at(&t.project.join("src"));
        for tool in ["Glob", "Grep", "LS"] {
            let input = json!({ "path": src, "pattern": "**/*.rs", "glob": "*.rs" });
            assert_eq!(decide(&t, tool, &input), Some(Ok(())), "{tool}");
        }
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
            "src/main.rs".to_owned(),
            "/etc/hosts".to_owned(),
        ] {
            let got = decide(&t, "Read", &json!({ "file_path": path }));
            let why = got.and_then(Result::err).unwrap_or_default();
            assert!(why.starts_with(REFUSED), "{path}: {why}");
        }
        let src = at(&p.join("src"));
        for (tool, input) in [
            ("Glob", json!({ "pattern": "**/*" })),
            ("Glob", json!({ "path": src, "pattern": "../../**" })),
            ("Glob", json!({ "path": src, "pattern": "/etc/*" })),
            (
                "Grep",
                json!({ "path": src, "pattern": "x", "glob": "../*" }),
            ),
            ("Grep", json!({ "path": at(&t.sibling), "pattern": "x" })),
            ("LS", json!({ "path": at(&p.join("out")) })),
        ] {
            let got = decide(&t, tool, &input);
            assert!(matches!(got, Some(Err(_))), "{tool} {input}: {got:?}");
        }
    }

    #[test]
    fn commands_edits_and_other_tools_are_refused_without_asking() {
        let t = tree();
        let inside = json!({ "file_path": at(&t.project.join("a.rs")), "content": "" });
        for tool in ["Bash", "Write", "Edit", "MultiEdit", "NotebookEdit"] {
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
