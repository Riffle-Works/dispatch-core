//! `overseer.decide`: the Overseer's own tool calls (Claude Code's hook and
//! prompt tool, Codex's approval requests), decided by the runner's policy
//! as a run in manual mode would be. Two kinds
//! of its Dispatch tools are allowed outright: those whose method is marked
//! as a read (`.reads()`), and an exact list with its actions
//! (`overseer_act`, `_create_task`, `_create_plan`,
//! `_dispatch`, `_answer`, `_edit_task`, `_message_run`,
//! `_send_as_person`), whose consent the core decides inside
//! (`consent`): asking here too would ask twice and make grants and the
//! person's own words useless. `session_delete` too, but only without `force`:
//! stopping a live session asks its person.
//! In an automation's turn, the ones among them that write without going
//! through `overseer.act` are refused unless its grants name them
//! (`automation::tool_refusal`).
//! Besides those, it may `Read` a file inside a project's folder, and one
//! elsewhere once its person allowed it (`reading_gate`); every other
//! built-in tool, a shell or an edit above all, is refused at once
//! (`look`), never asked about. A Dispatch tool that writes is decided as
//! usual, and may ask its person.

use std::sync::Arc;

use kernel::methods::{Access, Caller, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use runner::model::{Mode, Phase};
use runner::policy::{self, Call, Decision, GateKind, Stage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::live::{Live, say, say_with, set_waiting};
use super::store::{self, Conversation};
use super::{flag, look, reading_gate, role};

/// The Dispatch tools the Overseer calls without asking besides those whose
/// method is marked as a read (`.reads()`), by the exact names Claude Code
/// gives them (`mcp__<server>__<tool>`, the server `dispatch`).
const ALLOWED: &[&str] = &[
    "mcp__dispatch__worktrees_clean",
    "mcp__dispatch__overseer_clean_worktrees",
    "mcp__dispatch__overseer_add_project",
    "mcp__dispatch__overseer_act",
    "mcp__dispatch__overseer_create_task",
    "mcp__dispatch__overseer_create_plan",
    "mcp__dispatch__overseer_dispatch",
    "mcp__dispatch__milestone_dispatch",
    "mcp__dispatch__overseer_answer",
    "mcp__dispatch__overseer_edit_task",
    "mcp__dispatch__overseer_message_run",
    "mcp__dispatch__overseer_send_as_person",
    "mcp__dispatch__overseer_send_back",
    "mcp__dispatch__overseer_move_run",
    "mcp__dispatch__overseer_answer_request",
    "mcp__dispatch__overseer_ask",
    // Merging, landing and changing the policy: the person's policy
    // decides inside each, never this list.
    "mcp__dispatch__run_merge",
    "mcp__dispatch__milestone_land",
    "mcp__dispatch__policy_set",
    // Its own task list, and a file handed to the person it works for.
    "mcp__dispatch__plan_set",
    "mcp__dispatch__file_share",
    "mcp__dispatch__followup_add",
    "mcp__dispatch__followup_set",
    "mcp__dispatch__followup_done",
    // A watch's command asks its person through the action gate instead.
    "mcp__dispatch__watch_start",
    "mcp__dispatch__watch_stop",
    // Reads that also note they were read.
    "mcp__dispatch__memory_search",
    "mcp__dispatch__memory_read",
    "mcp__dispatch__inbox_read",
];

/// Deleting a session: outright only without `force`, which stops live work
/// and so asks its person through a gate.
const SESSION_DELETE: &str = "mcp__dispatch__session_delete";

/// Saving a memory: outright only to its person's own, personal memory.
const MEMORY_SAVE: &str = "mcp__dispatch__memory_save";

/// Whether the Overseer may call `tool` with `input` without anyone deciding.
fn allowed_outright(tool: &str, input: &Value) -> bool {
    if tool == SESSION_DELETE {
        return input["force"] != Value::Bool(true);
    }
    // The core itself takes only the person's own words, in a turn that
    // answers them (`said`): asking them again would ask twice.
    if tool == MEMORY_SAVE {
        return input["scope"] == "personal";
    }
    reads(tool) || ALLOWED.contains(&tool)
}

/// Whether `tool`, as Claude Code names it, is a Dispatch tool that only
/// reads: an ask for one, in any mode or turn, only stalls it.
pub fn reads(tool: &str) -> bool {
    tool.strip_prefix("mcp__dispatch__")
        .is_some_and(crate::mcp::tools::only_reads)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DecideParams {
    /// The tool, as the agent names it.
    tool: String,
    #[serde(default)]
    input: Value,
    /// `hook` or `approval`.
    stage: String,
    /// A gate this call is waiting on: the decision once it is answered.
    gate: Option<String>,
    /// The session's scratchpad folder, as Claude Code told its hook
    /// (`scratchpad_dir`): a write inside it needs no one's yes.
    scratchpad: Option<String>,
}

/// A decision, in the shape `run.decide` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Decided {
    /// `allow`, `deny`, `pass` or `wait`.
    pub(super) decision: String,
    pub(super) reason: Option<String>,
    pub(super) gate: Option<String>,
    /// With `allow`: the input to go on with in place of the one sent, such
    /// as a read's path with its symlinks resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) input: Option<Value>,
}

pub(super) fn decided(decision: &str, reason: Option<String>, gate: Option<String>) -> Decided {
    Decided {
        decision: decision.into(),
        reason,
        gate,
        input: None,
    }
}

pub(super) fn note(ctx: &Ctx<'_>, c: &Conversation, text: &str) -> Result<(), RpcError> {
    ctx.kernel
        .write(|w| say(w, &c.id, None, "system", text, true))
}

/// The decision once the gate a call waited on is answered.
fn answered(ctx: &Ctx<'_>, c: &Conversation, tool: &str, gate: &str) -> Result<Decided, RpcError> {
    let got = ctx
        .kernel
        .call(ctx.caller, "gate.get", json!({ "gate": gate }))?;
    let Some(answer) = got.get("answer").filter(|a| !a.is_null()) else {
        return Ok(decided("wait", None, Some(gate.to_owned())));
    };
    let choice = answer["choice"].as_str().unwrap_or("deny");
    note(ctx, c, &format!("{tool}: a person answered {choice}"))?;
    ctx.kernel.write(|w| set_waiting(w, &c.id, None))?;
    match choice {
        "approve" | "grant" => Ok(decided("allow", None, None)),
        "approve-session" => {
            ctx.kernel.write(|w| {
                let mut spec = store::spec(w.conn(), &c.id)?;
                if !spec.approved.iter().any(|t| t == tool) {
                    spec.approved.push(tool.to_owned());
                }
                store::save_spec(w.conn(), &c.id, &spec)
            })?;
            Ok(decided("allow", None, None))
        }
        _ => {
            let said = answer["body"].as_str().unwrap_or(choice);
            Ok(decided(
                "deny",
                Some(format!("A person denied this: {said}")),
                None,
            ))
        }
    }
}

/// The Overseer's own gate as Needs you lists it: what its chat card
/// carries, so its person answers it there with the same buttons.
fn own_gate(
    c: &Conversation,
    gate: &str,
    ty: &str,
    message: &Value,
    body: &str,
    data: &Value,
) -> flag::Waiting {
    let choices: Vec<String> =
        serde_json::from_value(message["choices"].clone()).unwrap_or_default();
    let at = message["createdAtMs"].as_i64().unwrap_or_default();
    let mut w = flag::gate(
        gate,
        ty,
        &choices,
        flag::Who::Overseer,
        flag::asked(body, Some(data)),
        at,
    );
    w.session.clone_from(&c.session);
    w
}

/// Raise a gate as `caller` and have the call wait on it.
pub(super) fn wait_on(
    ctx: &Ctx<'_>,
    caller: Caller,
    c: &Conversation,
    ty: &str,
    body: String,
    data: &Value,
) -> Result<Decided, RpcError> {
    let sent = ctx.kernel.call(
        caller,
        "gate.ask",
        json!({ "type": ty, "body": body, "data": data }),
    )?;
    let gate = sent["message"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let card = own_gate(c, &gate, ty, &sent["message"], &body, data);
    ctx.kernel.write(|w| {
        // Its person answers it from the chat as from Needs you; the
        // agent, which is the one waiting, is never told.
        say_with(
            w,
            &c.id,
            Some(&flag::key(&card)),
            "report",
            &card.todo,
            true,
            Some(&flag::refs(&card)),
        )?;
        set_waiting(w, &c.id, Some(&gate))
    })?;
    Ok(decided("wait", Some(body), Some(gate)))
}

fn decide(live: &Live, ctx: &Ctx<'_>, p: &DecideParams) -> Result<Decided, RpcError> {
    let c = role::mine(ctx)?;
    // A firing's turn writes outside `overseer.act` only as its automation
    // was approved to, and never in a dry run.
    let firing = ctx
        .kernel
        .read(|conn| crate::methods::automation::firing_of(conn, &c.id))?;
    if let Some(why) = firing
        .as_ref()
        .and_then(|f| crate::methods::automation::tool_refusal(f, &p.tool))
    {
        note(ctx, &c, &format!("{}: refused, {why}", p.tool))?;
        return Ok(decided("deny", Some(why), None));
    }
    if allowed_outright(&p.tool, &p.input) {
        return Ok(decided("allow", None, None));
    }
    let stage = match p.stage.as_str() {
        "hook" => Stage::Hook,
        "approval" => Stage::Approval,
        other => {
            return Err(RpcError::invalid_params(format!(
                "`stage` is `hook` or `approval`, not `{other}`"
            )));
        }
    };
    if p.tool == "Read" {
        let mut folders = ctx.kernel.read(super::projects::folders)?;
        // And what its person attached in this conversation.
        let attached = super::attach::folder(&live.dir, &c.id);
        folders.extend(terminals::platform::canonical(&attached).ok());
        return reading_gate::read(live, ctx, &c, &p.input, p.gate.as_deref(), &folders);
    }
    if let Some(why) = look::rule(&p.tool, stage) {
        note(ctx, &c, &format!("{}: refused, {why}", p.tool))?;
        return Ok(decided("deny", Some(why), None));
    }
    if let Some(gate) = &p.gate {
        return answered(ctx, &c, &p.tool, gate);
    }
    let approved = ctx.kernel.read(|conn| store::spec(conn, &c.id))?.approved;
    let dir = terminals::platform::canonical(&live.dir).unwrap_or_else(|_| live.dir.clone());
    let call = Call {
        tool: &p.tool,
        input: &p.input,
        stage,
        phase: Phase::Work,
        mode: Mode::Manual,
        worktree: &dir,
        scratchpad: p.scratchpad.as_deref().map(std::path::Path::new),
        cwd: None,
        claude_config: None,
        approved: &approved,
        rung: 0,
    };
    match policy::decide(&call) {
        Decision::Allow => Ok(decided("allow", None, None)),
        Decision::Pass => Ok(decided("pass", None, None)),
        Decision::Deny(why) => {
            note(ctx, &c, &format!("{}: denied, {why}", p.tool))?;
            Ok(decided("deny", Some(why), None))
        }
        Decision::Gate { kind, body, data } => {
            let ty = match kind {
                GateKind::ToolApproval => "tool-approval",
                GateKind::Scope => "scope",
            };
            let data = Value::Object(data);
            wait_on(ctx, ctx.caller, &c, ty, body, &data)
        }
    }
}

pub fn register(table: &mut MethodTable, live: &Arc<Live>) {
    let l = live.clone();
    table.add(
        method(
            "overseer.decide",
            "Decide a tool call the Overseer's agent wants to make.\n\nAllows, denies, has no \
             opinion, or asks its person through a gate and answers `wait`; call again with \
             the gate once it is answered.",
            move |ctx, p: DecideParams| decide(&l, ctx, &p),
        )
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_read_tools_are_allowed_outright() {
        assert!(allowed_outright(
            "mcp__dispatch__overseer_stuck",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_projects",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_files",
            &Value::Null
        ));
        assert!(allowed_outright("mcp__dispatch__task_get", &Value::Null));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_create_plan",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_answer",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_edit_task",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_message_run",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__session_delete",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__session_delete",
            &json!({ "session": "t1", "force": false })
        ));
        assert!(
            !allowed_outright(
                "mcp__dispatch__session_delete",
                &json!({ "session": "t1", "force": true })
            ),
            "stopping live work asks its person"
        );
        assert!(allowed_outright(
            "mcp__dispatch__session_list",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__overseer_send_as_person",
            &Value::Null
        ));
        assert!(allowed_outright("mcp__dispatch__run_diff", &Value::Null));
        assert!(allowed_outright(
            "mcp__dispatch__planning_digest",
            &Value::Null
        ));
        assert!(allowed_outright(
            "mcp__dispatch__planning_audit",
            &Value::Null
        ));
        for tool in [
            "mcp__dispatch__planning_allocate",
            "mcp__dispatch__evil",
            "mcp__dispatch__x__y",
            "mcp__dispatch__overseer_stuck__x",
            "mcp__dispatch__task_comment",
            "mcp__dispatch__doc_save",
            "mcp__dispatch__msg_send",
            "Bash",
        ] {
            assert!(!allowed_outright(tool, &Value::Null), "{tool}");
        }
    }

    #[test]
    fn only_a_personal_memory_is_saved_outright() {
        let save = |input: Value| allowed_outright("mcp__dispatch__memory_save", &input);
        assert!(save(json!({ "scope": "personal" })));
        assert!(!save(json!({ "scope": "team" })));
        assert!(!save(json!({})), "team is the default");
    }

    /// Tools that change something outside the core's own consent, so
    /// their person may be asked. Every other tool reads, and never asks.
    const MAY_ASK: &[&str] = &[
        "session_label",
        "session_purpose",
        "msg_send",
        "msg_reply",
        "msg_ask",
        "msg_wake",
        "gate_ask",
        "channel_join",
        "channel_leave",
        "doc_save",
        "doc_link",
        "memory_save",
        // The person's signed-in browser.
        "browser",
        "sim_boot",
        "sim_build",
        "sim_install",
        "sim_launch",
        "sim_openurl",
        "sim_tap",
        "sim_swipe",
        "sim_type",
        "task_comment",
        "task_set",
        "task_claim",
        "task_release",
        "task_request",
        "record_evidence",
        "record_mutation",
        "record_report",
        "record_done",
        "approve",
        "linear_state",
        "linear_comment",
        "linear_watch",
    ];

    #[test]
    fn every_read_tool_is_allowed_outright() {
        for tool in [
            "linear_search",
            "linear_issue",
            "task_get",
            "task_list",
            "run_list",
            "run_outcome",
            "doc_read",
            "doc_search",
            "overseer_projects",
        ] {
            let name = format!("mcp__dispatch__{tool}");
            assert!(allowed_outright(&name, &Value::Null), "{name} would ask");
        }
        let mut unsorted = Vec::new();
        for tool in crate::mcp::tools::for_runs() {
            let name = format!("mcp__dispatch__{}", tool.name);
            if !allowed_outright(&name, &Value::Null) && !MAY_ASK.contains(&tool.name) {
                unsorted.push(tool.name);
            }
        }
        assert!(
            unsorted.is_empty(),
            "a read is marked `.reads()`, a write listed in MAY_ASK: {unsorted:?}"
        );
    }

    /// A tool named for reading is never left to ask: its method is marked
    /// `.reads()`, or it is in `ALLOWED` because it also notes something.
    #[test]
    fn a_tool_named_as_a_read_never_asks() {
        const READS: &[&str] = &[
            "get",
            "list",
            "read",
            "search",
            "status",
            "usage",
            "diff",
            "thread",
            "wait",
            "outcome",
            "screenshot",
            "digest",
            "audit",
            "whoami",
        ];
        let named: Vec<&str> = (crate::mcp::tools::for_runs().iter())
            .chain(&crate::mcp::overseer_tools::list())
            .map(|t| t.name)
            .filter(|n| READS.contains(&n.rsplit('_').next().unwrap_or(n)))
            .collect();
        for tool in ["chat_read", "chat_search", "msg_wait", "sim_screenshot"] {
            assert!(named.contains(&tool), "{tool} is a tool");
        }
        let asks: Vec<&str> = (named.into_iter())
            .filter(|n| !allowed_outright(&format!("mcp__dispatch__{n}"), &Value::Null))
            .collect();
        assert!(asks.is_empty(), "these only read, yet ask: {asks:?}");
    }

    /// The mark is never on a tool that may ask, so a write cannot pass as
    /// a read.
    #[test]
    fn no_tool_that_may_ask_is_marked_as_a_read() {
        for tool in crate::mcp::tools::for_runs() {
            assert!(
                !(tool.reads && MAY_ASK.contains(&tool.name)),
                "{} is both",
                tool.name
            );
        }
    }

    /// Every Overseer tool is a read or an action whose consent the core
    /// decides inside; one left off stalls its turn behind a gate.
    #[test]
    fn every_overseer_tool_is_allowed_outright() {
        for tool in crate::mcp::overseer_tools::list() {
            let name = format!("mcp__dispatch__{}", tool.name);
            assert!(
                allowed_outright(&name, &Value::Null),
                "{name} would ask its person"
            );
        }
        assert!(allowed_outright("mcp__dispatch__task_next", &Value::Null));
    }
}
