//! A run's own Dispatch calls: the MCP tools that stay inside the run, which
//! its agent calls without asking anyone, whatever its mode.
//!
//! Names are matched exactly as Claude Code gives them
//! (`mcp__dispatch__<tool>`): another server's tool, or a name that merely
//! starts like one, still asks. A tool that could reach beyond the run is
//! allowed only when its arguments keep it inside, read strictly: a message
//! only to the run's own person, a comment only on the run's own task.
//! Anything else (messages to other sessions or channels, joining a
//! channel, replies, links) follows the run's mode. A call with a key its
//! method does not take is let through unasked: the core refuses it whole
//! (`deny_unknown_fields`) and tells the agent the fields it takes, so
//! asking a person about it would only be noise.

use serde_json::Value;

use crate::policy::{Call, Decision, Stage, decide};

/// Dispatch tools a run calls without asking, whatever their arguments:
/// reads (Linear's included, and waiting on a question it asked), its own
/// label, its gates to its person, its
/// evidence, report and status, doc and memory saves (project-scoped, and turned into
/// proposals), watching a Linear issue (a notice to its own inbox), and
/// asking the Overseer for a task (only a request: the Overseer decides),
/// its own follow-ups (a session reaches only the ones it filed), and its
/// own watches (the core decides a watch's command as it would its Bash).
/// Its task list and the files it hands its person are its own too.
/// Moving or commenting on a Linear issue asks, and so do its person's
/// browser and past chats.
pub const OWN_TOOLS: &[&str] = &[
    "mcp__dispatch__whoami",
    "mcp__dispatch__session_label",
    "mcp__dispatch__session_purpose",
    "mcp__dispatch__agent_list",
    "mcp__dispatch__session_get",
    "mcp__dispatch__msg_thread",
    "mcp__dispatch__msg_wait",
    "mcp__dispatch__gate_ask",
    "mcp__dispatch__gate_get",
    "mcp__dispatch__doc_list",
    "mcp__dispatch__doc_read",
    "mcp__dispatch__doc_search",
    "mcp__dispatch__doc_save",
    "mcp__dispatch__memory_search",
    "mcp__dispatch__memory_read",
    "mcp__dispatch__memory_save",
    "mcp__dispatch__inbox_read",
    "mcp__dispatch__task_get",
    "mcp__dispatch__task_list",
    "mcp__dispatch__task_next",
    "mcp__dispatch__channel_list",
    "mcp__dispatch__run_list",
    "mcp__dispatch__run_outcome",
    "mcp__dispatch__task_request",
    "mcp__dispatch__record_evidence",
    "mcp__dispatch__record_mutation",
    "mcp__dispatch__record_report",
    "mcp__dispatch__record_done",
    "mcp__dispatch__linear_issue",
    "mcp__dispatch__linear_search",
    "mcp__dispatch__linear_watch",
    "mcp__dispatch__followup_add",
    "mcp__dispatch__followup_list",
    "mcp__dispatch__followup_set",
    "mcp__dispatch__followup_done",
    "mcp__dispatch__plan_set",
    "mcp__dispatch__file_share",
    "mcp__dispatch__sim_list",
    "mcp__dispatch__sim_screenshot",
    "mcp__dispatch__watch_start",
    "mcp__dispatch__watch_list",
    "mcp__dispatch__watch_stop",
];

/// A message to its person: allowed only with these arguments.
pub const SEND: &str = "mcp__dispatch__msg_send";
/// A comment on its own task: allowed only with these arguments.
pub const COMMENT: &str = "mcp__dispatch__task_comment";

/// Who and what is the run's own.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    /// The run's person: `human:<operator>`.
    pub person: &'a str,
    pub project: &'a str,
    pub task: &'a str,
}

/// Every key `message.send` takes.
pub const SEND_KEYS: &[&str] = &[
    "to",
    "body",
    "kind",
    "replyTo",
    "data",
    "urgent",
    "blocking",
    "choices",
    "choice",
    "expiresAtMs",
    "key",
    "as",
];
/// Every key `task.comment` takes.
pub const COMMENT_KEYS: &[&str] = &["project", "id", "text", "cid"];

/// Whether `input` is an object holding only `keys`.
fn only_keys<'v>(input: &'v Value, keys: &[&str]) -> Option<&'v serde_json::Map<String, Value>> {
    let map = input.as_object()?;
    map.keys()
        .all(|k| keys.contains(&k.as_str()))
        .then_some(map)
}

/// Whether the method refuses `input` whole for a key it does not take.
fn refused(input: &Value, keys: &[&str]) -> bool {
    input
        .as_object()
        .is_some_and(|map| map.keys().any(|k| !keys.contains(&k.as_str())))
}

/// A `msg_send` whose only recipient is the run's person: no thread, no
/// channel, no other session.
fn to_person_only(input: &Value, person: &str) -> bool {
    let Some(map) = only_keys(
        input,
        &[
            "to",
            "body",
            "kind",
            "blocking",
            "urgent",
            "choices",
            "data",
            "expiresAtMs",
            "key",
        ],
    ) else {
        return false;
    };
    let to = map.get("to").and_then(Value::as_array);
    let kind_ok = map
        .get("kind")
        .is_none_or(|k| matches!(k.as_str(), Some("message" | "question" | "notice")));
    kind_ok && to.is_some_and(|to| !to.is_empty() && to.iter().all(|a| a == person))
}

/// A `task_comment` on the run's own task, its project and id left out
/// (the run fills them in) or naming exactly that task.
fn on_own_task(input: &Value, own: &Own<'_>) -> bool {
    let Some(map) = only_keys(input, COMMENT_KEYS) else {
        return false;
    };
    let is = |key: &str, want: &str| map.get(key).is_none_or(|v| v == want);
    is("project", own.project) && is("id", own.task)
}

/// Whether a run may make this Dispatch call without asking anyone.
pub fn own_call(tool: &str, input: &Value, own: &Own<'_>) -> bool {
    OWN_TOOLS.contains(&tool)
        || (tool == SEND && (to_person_only(input, own.person) || refused(input, SEND_KEYS)))
        || (tool == COMMENT && (on_own_task(input, own) || refused(input, COMMENT_KEYS)))
}

/// Decide one call a run's agent makes: as [`decide`], except that its own
/// Dispatch calls never ask. The Overseer's agent is decided by [`decide`]
/// alone: its Dispatch tools that write ask its person.
pub fn decide_run(c: &Call<'_>, own: &Own<'_>) -> Decision {
    if c.stage == Stage::Approval && !c.phase.is_review() && own_call(c.tool, c.input, own) {
        return Decision::Allow;
    }
    decide(c)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::model::{Mode, Phase};

    const OWN: Own<'static> = Own {
        person: "human:me",
        project: "p-1",
        task: "t-1",
    };

    fn asks(tool: &str, input: &Value) -> Decision {
        decide_run(
            &Call {
                tool,
                input,
                stage: Stage::Approval,
                phase: Phase::Work,
                mode: Mode::Manual,
                worktree: Path::new("/w/r-1"),
                scratchpad: None,
                cwd: None,
                claude_config: None,
                approved: &[],
                rung: 1,
            },
            &OWN,
        )
    }

    fn gated(d: &Decision) -> bool {
        matches!(d, Decision::Gate { .. })
    }

    #[test]
    fn a_runs_own_dispatch_tools_never_ask_and_near_misses_do() {
        let none = json!({});
        for tool in ["mcp__dispatch__run_list", "mcp__dispatch__gate_ask"] {
            assert_eq!(asks(tool, &none), Decision::Allow, "{tool}");
        }
        for tool in [
            "mcp__dispatch__run_list_x",
            "mcp__dispatchx__run_list",
            "mcp__other__run_list",
            "mcp__dispatch__approve",
            "mcp__dispatch__overseer_act",
            "mcp__dispatch__channel_join",
            "mcp__dispatch__msg_reply",
            "mcp__dispatch__doc_link",
            "mcp__dispatch__",
            "run_list",
        ] {
            assert!(gated(&asks(tool, &none)), "{tool}");
        }
    }

    #[test]
    fn a_message_is_its_own_only_when_it_goes_to_its_person_alone() {
        let me = json!({ "to": ["human:me"], "body": "Which cache?", "kind": "question",
                         "blocking": true });
        assert_eq!(asks(SEND, &me), Decision::Allow);
        for other in [
            json!({ "to": ["agent:me/t-9"], "body": "x" }),
            json!({ "to": ["human:me", "channel:all"], "body": "x" }),
            json!({ "to": ["human:mex"], "body": "x" }),
            json!({ "to": [], "body": "x" }),
            json!({ "body": "x" }),
            json!({ "to": "human:me", "body": "x" }),
            json!({ "to": ["human:me"], "body": "x", "replyTo": "m-1" }),
            json!({ "to": ["human:me"], "body": "x", "kind": "handoff" }),
        ] {
            assert!(gated(&asks(SEND, &other)), "{other}");
        }
        // The core refuses a key `message.send` does not take, whoever it
        // is to: nothing to ask a person about.
        for malformed in [
            json!({ "to": ["agent:me/t-9"], "text": "x" }),
            json!({ "recipient": "human:me", "body": "x" }),
        ] {
            assert_eq!(asks(SEND, &malformed), Decision::Allow, "{malformed}");
        }
    }

    #[test]
    fn a_comment_is_its_own_only_on_its_own_task() {
        for mine in [
            json!({ "text": "hi" }),
            json!({ "project": "p-1", "id": "t-1", "text": "hi" }),
        ] {
            assert_eq!(asks(COMMENT, &mine), Decision::Allow, "{mine}");
        }
        for other in [
            json!({ "id": "t-2", "text": "hi" }),
            json!({ "project": "p-2", "text": "hi" }),
            json!({ "project": "p-1", "id": "t-2", "text": "hi", "cid": "c-1" }),
        ] {
            assert!(gated(&asks(COMMENT, &other)), "{other}");
        }
        // What a real agent sent: the core refuses each whole, naming the
        // fields `task.comment` takes, so no person is asked.
        for malformed in [
            json!({ "id": "t-2", "body": "hi" }),
            json!({ "task": "t-1", "body": "hi" }),
            json!({ "text": "hi", "extra": 1 }),
        ] {
            assert_eq!(asks(COMMENT, &malformed), Decision::Allow, "{malformed}");
        }
    }

    #[test]
    fn a_review_asks_nothing_and_the_overseer_is_decided_alone() {
        let none = json!({});
        let mut c = Call {
            tool: "mcp__dispatch__run_list",
            input: &none,
            stage: Stage::Approval,
            phase: Phase::Review,
            mode: Mode::Manual,
            worktree: Path::new("/w/r-1"),
            scratchpad: None,
            cwd: None,
            claude_config: None,
            approved: &[],
            rung: 1,
        };
        assert!(matches!(decide_run(&c, &OWN), Decision::Deny(_)));
        c.phase = Phase::Work;
        assert!(gated(&decide(&c)), "only a run's own");
    }
}
