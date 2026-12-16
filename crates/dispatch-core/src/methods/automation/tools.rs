//! The Overseer's tools that change something without going through
//! `overseer.act` (so no grant, gate or dry run reaches them there). In a
//! firing's turn each is refused unless its automation's approved grants
//! name it, and always in a dry run. Decided from values.

use super::store::FiringOf;

/// The tools that write outside `overseer.act`, by their short names, as an
/// automation's grants name them.
pub const TOOL_GRANTS: &[&str] = &[
    "session_delete",
    "watch_start",
    "watch_stop",
    "followup_add",
    "followup_set",
    "followup_done",
    "worktrees_clean",
    "overseer_clean_worktrees",
];

/// Why a firing may not call `tool` (as its agent names it), or `None` when
/// it may (a tool not listed here is decided as for any Overseer turn).
pub fn tool_refusal(f: &FiringOf, tool: &str) -> Option<String> {
    let short = tool.strip_prefix("mcp__dispatch__").unwrap_or(tool);
    if !TOOL_GRANTS.contains(&short) {
        return None;
    }
    if f.dry {
        return Some(format!(
            "a dry run changes nothing: say that you would call `{short}`, and why"
        ));
    }
    if f.grants.iter().any(|g| g == short) {
        return None;
    }
    Some(format!(
        "this automation's grants do not name `{short}`; say in your account that it is \
         needed, for your person to decide"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn firing(grants: &[&str], dry: bool) -> FiringOf {
        FiringOf {
            grants: grants.iter().map(|g| (*g).to_owned()).collect(),
            dry,
            task: None,
        }
    }

    #[test]
    fn a_firing_calls_a_writing_tool_only_when_its_grants_name_it_and_never_dry() {
        let none = firing(&[], false);
        for tool in TOOL_GRANTS {
            let named = format!("mcp__dispatch__{tool}");
            assert!(tool_refusal(&none, &named).is_some(), "{tool} is refused");
        }
        let granted = firing(&["session_delete"], false);
        assert_eq!(
            tool_refusal(&granted, "mcp__dispatch__session_delete"),
            None
        );
        assert!(tool_refusal(&granted, "mcp__dispatch__watch_stop").is_some());
        // Starting a watch runs a command on this machine: only when named.
        assert!(tool_refusal(&none, "mcp__dispatch__watch_start").is_some());
        let watcher = firing(&["watch_start"], false);
        assert_eq!(tool_refusal(&watcher, "mcp__dispatch__watch_start"), None);
        let dry_watch = firing(&["watch_start"], true);
        assert!(tool_refusal(&dry_watch, "mcp__dispatch__watch_start").is_some());
        let dry = firing(&["session_delete"], true);
        let why = tool_refusal(&dry, "mcp__dispatch__session_delete").unwrap();
        assert!(why.contains("dry run"), "{why}");
        assert_eq!(
            tool_refusal(&none, "mcp__dispatch__task_get"),
            None,
            "reads are decided as usual"
        );
    }
}
