//! What the Overseer may do besides its Dispatch tools: `Read` one file
//! (`reading` decides which, and may ask its person). It never runs a
//! command, edits a file or searches the disk: any other built-in tool is
//! refused at once, in words that tell it why.

use runner::policy::{Stage, runs_shell, writes_files};

/// What every refusal says.
pub const REFUSED: &str =
    "You work through your Dispatch tools; ask your person if you need something else.";

/// Built-in tools refused even where Claude Code would not ask: they walk
/// folders recursively, where a symlink inside a project leads out of it.
const SEARCH_TOOLS: &[&str] = &["Glob", "Grep", "LS"];

/// The Overseer's own rule for a tool call, before the runner's policy:
/// `Some` to refuse it with that reason, and `None` for a Dispatch tool off
/// the allow list, which the policy decides (it may ask the person, in Needs
/// you), or a built-in that asks no one (`ToolSearch`).
pub fn rule(tool: &str, stage: Stage) -> Option<String> {
    if runs_shell(tool)
        || writes_files(tool)
        || SEARCH_TOOLS.contains(&tool)
        || runner::claude::OVERSEER_DENIED.contains(&tool)
    {
        return Some(REFUSED.to_owned());
    }
    if stage == Stage::Approval && !tool.starts_with("mcp__dispatch__") {
        return Some(REFUSED.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool it is not offered is refused too, should an agent call it.
    #[test]
    fn every_tool_the_overseer_is_not_offered_is_refused() {
        for tool in runner::claude::OVERSEER_DENIED {
            for stage in [Stage::Hook, Stage::Approval] {
                assert_eq!(rule(tool, stage), Some(REFUSED.to_owned()), "{tool}");
            }
        }
    }

    #[test]
    fn commands_edits_searches_and_other_tools_are_refused_without_asking() {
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
            assert_eq!(rule(tool, Stage::Hook), Some(REFUSED.to_owned()), "{tool}");
        }
        let ask = |tool| rule(tool, Stage::Approval);
        for tool in ["WebFetch", "codex.commandExecution", "mcp__other__x"] {
            assert_eq!(ask(tool), Some(REFUSED.to_owned()), "{tool}");
        }
        assert_eq!(ask("mcp__dispatch__task_comment"), None, "the policy asks");
        assert_eq!(rule("ToolSearch", Stage::Hook), None, "no opinion");
    }
}
