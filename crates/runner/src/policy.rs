//! Deciding a tool call: allow it, deny it, have no opinion, or ask a person.
//!
//! The same decision answers Claude Code's `PreToolUse` hook (which sees
//! every call), its permission prompt tool, and Codex's approval requests.
//! The floor and the worktree are checked at every stage; the mode and the
//! autonomy rung only decide calls the agent asked about, except a run's
//! own Dispatch calls (`crate::own`), which never ask. The task's
//! declared files decide nothing: they are advisory, and a write outside
//! them is recorded onto the task (`scope`), never held.

use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::model::{Mode, Phase};

/// Where the question comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Before every call (Claude's hook): only the floor and the worktree.
    Hook,
    /// The agent asked for permission (Claude's prompt tool, Codex).
    Approval,
}

/// One tool call to decide.
#[derive(Debug, Clone)]
pub struct Call<'a> {
    pub tool: &'a str,
    pub input: &'a Value,
    pub stage: Stage,
    pub phase: Phase,
    pub mode: Mode,
    pub worktree: &'a Path,
    /// The scratchpad folder Claude Code named for the session, if it did.
    pub scratchpad: Option<&'a Path>,
    /// Claude Code's config folder, whose memory no run writes.
    pub claude_config: Option<&'a Path>,
    /// Tools a person approved for the rest of the run.
    pub approved: &'a [String],
    pub rung: u8,
}

/// The kind of question asked of a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateKind {
    ToolApproval,
    Scope,
}

/// What to do with a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    Deny(String),
    /// No opinion: the agent's own permission flow decides.
    Pass,
    /// Ask a person, with this question and the gate's data.
    Gate {
        kind: GateKind,
        body: String,
        data: Map<String, Value>,
    },
}

/// Tools that write the files their input names.
const WRITE_TOOLS: &[&str] = &[
    "Write",
    "Edit",
    "MultiEdit",
    "NotebookEdit",
    "codex.fileChange",
];
/// Tools that run a shell command.
const SHELL_TOOLS: &[&str] = &["Bash", "codex.commandExecution"];

/// Whether `tool` writes the files its input names.
pub fn writes_files(tool: &str) -> bool {
    WRITE_TOOLS.contains(&tool)
}

/// Whether `tool` runs a shell command.
pub fn runs_shell(tool: &str) -> bool {
    SHELL_TOOLS.contains(&tool)
}

/// The command a shell call runs, as one string.
fn command_of(input: &Value) -> Option<String> {
    match &input["command"] {
        Value::String(s) => Some(s.clone()),
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// The paths a write call names, as given.
fn paths_of(input: &Value) -> Vec<String> {
    let mut out: Vec<String> = ["file_path", "notebook_path", "path"]
        .iter()
        .filter_map(|k| input[*k].as_str().map(str::to_owned))
        .collect();
    if let Some(list) = input["paths"].as_array() {
        out.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    out
}

/// `path` relative to `root`, with `.` and `..` resolved by name alone;
/// `None` when it leaves `root`. `real::inside` resolves symlinks first.
pub fn relative(root: &Path, path: &str) -> Option<String> {
    let full = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in full.components() {
        match c {
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
        }
    }
    let root_parts: Vec<String> = root
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.len() <= root_parts.len() || parts[..root_parts.len()] != root_parts[..] {
        return None;
    }
    Some(parts[root_parts.len()..].join("/"))
}

/// The files inside `worktree` a write call names, relative to it, both
/// resolved through the filesystem. Empty for a call that writes nothing.
pub fn written(tool: &str, input: &Value, worktree: &Path) -> Vec<String> {
    if !WRITE_TOOLS.contains(&tool) {
        return Vec::new();
    }
    paths_of(input)
        .iter()
        .filter_map(|p| crate::real::inside(worktree, p))
        .collect()
}

/// Whether a declared `writes` list covers `file`.
pub fn covered(writes: &[String], file: &str) -> bool {
    !home::paths::overlapping(writes, &[file.to_owned()]).is_empty()
}

fn gate(kind: GateKind, body: String, data: &Value) -> Decision {
    Decision::Gate {
        kind,
        body,
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

/// Decide one call.
pub fn decide(c: &Call<'_>) -> Decision {
    let shell = SHELL_TOOLS.contains(&c.tool);
    let writes = WRITE_TOOLS.contains(&c.tool);
    if shell
        && let Some(command) = command_of(c.input)
        && let Some(what) = crate::floor::check(&command)
    {
        return gate(
            GateKind::ToolApproval,
            format!("The agent wants to run a {what}, which cannot be undone: {command}"),
            &json!({ "tool": c.tool, "input": c.input, "floor": what }),
        );
    }
    if c.phase.is_review() {
        if writes {
            return Decision::Deny("a review is read-only".into());
        }
        if c.stage == Stage::Approval {
            return Decision::Deny("a review runs without asking anyone".into());
        }
    }
    if writes {
        let outside: Vec<String> = paths_of(c.input)
            .into_iter()
            .filter(|p| crate::real::inside(c.worktree, p).is_none())
            .collect();
        // The agent's own scratchpad is its to write, like its worktree.
        let scratch = !outside.is_empty()
            && outside
                .iter()
                .all(|p| crate::scratch::mine(c.worktree, c.scratchpad, p));
        if scratch {
            return Decision::Allow;
        }
        if !outside.is_empty() {
            return gate(
                GateKind::Scope,
                format!(
                    "The agent wants to write outside its worktree: {}",
                    outside.join(", ")
                ),
                &json!({ "paths": outside, "reason": "outside the run's worktree" }),
            );
        }
    }
    if c.stage == Stage::Hook {
        return Decision::Pass;
    }
    let allowed = c.approved.iter().any(|t| t == c.tool)
        || c.mode == Mode::BypassPermissions
        || (c.mode == Mode::AcceptEdits && writes)
        || c.rung >= 3;
    if allowed {
        return Decision::Allow;
    }
    gate(
        GateKind::ToolApproval,
        format!(
            "The agent asks to use {}: {}",
            c.tool,
            crate::protocol::brief(c.input)
        ),
        &json!({ "tool": c.tool, "input": c.input }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call<'a>(tool: &'a str, input: &'a Value, stage: Stage) -> Call<'a> {
        Call {
            tool,
            input,
            stage,
            phase: Phase::Work,
            mode: Mode::Manual,
            worktree: Path::new("/w/r-1"),
            scratchpad: None,
            claude_config: None,
            approved: &[],
            rung: 1,
        }
    }

    #[test]
    fn paths_resolve_inside_the_worktree_only() {
        let root = Path::new("/w/r-1");
        assert_eq!(relative(root, "src/a.rs").as_deref(), Some("src/a.rs"));
        assert_eq!(
            relative(root, "/w/r-1/src/../b.rs").as_deref(),
            Some("b.rs")
        );
        assert_eq!(relative(root, "../r-2/x"), None);
        assert_eq!(relative(root, "/etc/passwd"), None);
    }

    #[test]
    fn a_write_anywhere_in_the_worktree_is_never_held() {
        let inside = json!({ "file_path": "/w/r-1/README.md", "content": "" });
        assert_eq!(decide(&call("Write", &inside, Stage::Hook)), Decision::Pass);
        let mut asked = call("Write", &inside, Stage::Approval);
        asked.mode = Mode::AcceptEdits;
        assert_eq!(decide(&asked), Decision::Allow);
        assert_eq!(
            written("Write", &inside, Path::new("/w/r-1")),
            vec!["README.md".to_owned()]
        );
        assert_eq!(
            written("Bash", &json!({ "command": "ls" }), Path::new("/w/r-1")),
            Vec::<String>::new()
        );
        let away = json!({ "file_path": "/etc/hosts", "content": "" });
        assert!(matches!(
            decide(&call("Write", &away, Stage::Hook)),
            Decision::Gate {
                kind: GateKind::Scope,
                ..
            }
        ));
    }

    #[test]
    fn a_codex_file_change_in_a_worktree_behind_a_symlink_is_inside() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("private/tmp/worktrees/r-1")).unwrap();
        terminals::platform::symlink(tmp.path().join("private/tmp"), tmp.path().join("tmp"))
            .unwrap();
        let root = tmp.path().join("private/tmp/worktrees/r-1");
        let named = tmp.path().join("tmp/worktrees/r-1/HELLO2.md");
        let input = json!({ "paths": [named.to_str().unwrap()] });
        let mut c = call("codex.fileChange", &input, Stage::Hook);
        c.worktree = &root;
        assert_eq!(decide(&c), Decision::Pass, "not gated as outside");
        assert_eq!(written(c.tool, &input, &root), vec!["HELLO2.md".to_owned()]);
        let escape = tmp.path().join("tmp/worktrees/r-1/../r-2/x");
        let away = json!({ "paths": [escape.to_str().unwrap()] });
        c.input = &away;
        assert!(matches!(
            decide(&c),
            Decision::Gate {
                kind: GateKind::Scope,
                ..
            }
        ));
    }

    #[test]
    fn its_own_scratchpad_is_written_without_asking_anywhere_else_asks() {
        let tmp = tempfile::tempdir().unwrap();
        let pad = tmp
            .path()
            .join("claude")
            .join("s")
            .join("1")
            .join("scratchpad");
        let other = tmp
            .path()
            .join("claude")
            .join("s")
            .join("2")
            .join("scratchpad");
        let at = |p: &Path| p.to_str().unwrap().to_owned();
        let notes = at(&pad.join("notes.md"));
        let input = json!({ "file_path": notes, "content": "" });
        for stage in [Stage::Hook, Stage::Approval] {
            let mut c = call("Write", &input, stage);
            c.scratchpad = Some(&pad);
            assert_eq!(decide(&c), Decision::Allow);
            // Without the folder Claude Code reported, it is outside.
            c.scratchpad = None;
            assert!(matches!(
                decide(&c),
                Decision::Gate {
                    kind: GateKind::Scope,
                    ..
                }
            ));
        }
        let both = json!({ "paths": [notes, at(&other.join("x"))] });
        let mut c = call("codex.fileChange", &both, Stage::Hook);
        c.scratchpad = Some(&pad);
        assert!(matches!(
            decide(&c),
            Decision::Gate {
                kind: GateKind::Scope,
                ..
            }
        ));
    }

    #[test]
    fn the_floor_holds_at_every_mode_and_rung() {
        let push = json!({ "command": "git push --force" });
        let mut c = call("Bash", &push, Stage::Hook);
        c.mode = Mode::BypassPermissions;
        c.rung = 4;
        assert!(matches!(
            decide(&c),
            Decision::Gate {
                kind: GateKind::ToolApproval,
                ..
            }
        ));
    }

    #[test]
    fn modes_and_rungs_decide_what_was_asked() {
        let ls = json!({ "command": "ls" });
        assert!(matches!(
            decide(&call("Bash", &ls, Stage::Approval)),
            Decision::Gate { .. }
        ));
        assert_eq!(decide(&call("Bash", &ls, Stage::Hook)), Decision::Pass);
        let mut c = call("Bash", &ls, Stage::Approval);
        c.approved = &[];
        c.rung = 3;
        assert_eq!(decide(&c), Decision::Allow);
        let mut r = call("Write", &ls, Stage::Hook);
        r.phase = Phase::Review;
        assert!(matches!(decide(&r), Decision::Deny(_)));
    }
}
