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
    /// The folder the call's shell is in, when the agent said.
    pub cwd: Option<&'a Path>,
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

/// Whether a call of Claude's shell only tidies or commits the run's own
/// worktree. Codex's never counts: a yes to it lifts its sandbox, and a
/// commit runs the repo's hooks; nor does a call leaving Claude's own.
fn tidies(c: &Call<'_>) -> bool {
    if c.tool != "Bash" || c.input["dangerouslyDisableSandbox"] == true {
        return false;
    }
    let (Some(command), Some(cwd)) = (c.input["command"].as_str(), c.cwd) else {
        return false;
    };
    crate::local::stays(command, cwd, c.worktree)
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
        // Its person's Claude memory is never a run's, so no one is asked.
        if let Some(config) = c.claude_config
            && outside
                .iter()
                .any(|p| crate::claude_memory::holds(config, p))
        {
            return Decision::Deny(crate::claude_memory::DENIED.into());
        }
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
        || (c.mode == Mode::Auto && tidies(c))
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
mod tests;
