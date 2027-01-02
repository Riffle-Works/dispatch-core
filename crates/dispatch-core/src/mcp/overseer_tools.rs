//! The Overseer's tools: its reads across every project, its spending, and
//! its actions. Listed only to the Overseer's own agent,
//! whose terminal says so (`DISPATCH_OVERSEER`); the core refuses them to
//! every other session anyway.

use super::brief;
use super::tools::{Tool, briefed, method_tool};

/// Whether this MCP serves the Overseer's agent.
pub fn serving_overseer() -> bool {
    std::env::var_os("DISPATCH_OVERSEER").is_some()
}

pub fn all() -> Vec<Tool> {
    if !serving_overseer() {
        return Vec::new();
    }
    list()
}

/// Every Overseer tool, whoever asks.
pub(crate) fn list() -> Vec<Tool> {
    vec![
        method_tool("overseer_projects", "overseer.projects"),
        method_tool("overseer_add_project", "overseer.addProject"),
        briefed(
            method_tool("overseer_files", "overseer.files"),
            "`files` has each folder once, with the names of the `count` files in it. \
             `truncated` says more matched than are here: pass `under` to see them.",
            brief::files,
        ),
        method_tool("overseer_stuck", "overseer.stuck"),
        method_tool("overseer_commands", "overseer.commands"),
        method_tool("overseer_command_output", "overseer.commandOutput"),
        method_tool("overseer_collisions", "overseer.collisions"),
        briefed(
            method_tool("overseer_attention", "overseer.attention"),
            "All `count` items are here. What a failed check printed is cut to the lines that \
             name the failure and its last ones, and a long summary to how it starts; \
             `run_outcome` has all that was kept. A long gate shows how it starts; `gate_get` \
             has all of it.",
            brief::attention,
        ),
        method_tool("overseer_history", "overseer.history"),
        method_tool("overseer_status", "overseer.status"),
        method_tool("overseer_grants", "overseer.grants"),
        method_tool("overseer_cost", "overseer.cost"),
        method_tool("machine_status", "machine.status"),
        method_tool("worktrees_usage", "worktrees.usage"),
        method_tool("worktrees_clean", "worktrees.clean"),
        method_tool("overseer_clean_worktrees", "overseer.cleanWorktrees"),
        method_tool("overseer_reports", "overseer.reports"),
        method_tool("overseer_act", "overseer.act"),
        method_tool("overseer_actions", "overseer.actions"),
        method_tool("overseer_create_task", "overseer.createTask"),
        method_tool("overseer_create_plan", "overseer.createPlan"),
        method_tool("overseer_dispatch", "overseer.dispatch"),
        method_tool("milestone_dispatch", "overseer.dispatchMilestone"),
        method_tool("overseer_answer", "overseer.answer"),
        method_tool("overseer_requests", "overseer.requests"),
        method_tool("overseer_answer_request", "overseer.answerRequest"),
        method_tool("overseer_edit_task", "overseer.editTask"),
        method_tool("overseer_message_run", "overseer.messageRun"),
        method_tool("overseer_send_as_person", "overseer.sendAsPerson"),
        method_tool("overseer_send_back", "overseer.sendBack"),
        method_tool("overseer_move_run", "overseer.moveRun"),
        method_tool("overseer_ask", "overseer.ask"),
        method_tool("run_merge", "run.merge"),
        method_tool("milestone_land", "milestone.land"),
        method_tool("policy_get", "policy.get"),
        method_tool("policy_set", "policy.set"),
        method_tool("run_diff", "run.diff"),
        method_tool("session_list", "session.list"),
        method_tool("session_delete", "session.remove"),
        method_tool("planning_digest", "planning.digest"),
        method_tool("planning_audit", "planning.audit"),
    ]
}
