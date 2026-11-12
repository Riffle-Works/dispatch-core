//! `overseer.decide`: the Overseer's own tool calls (Claude Code's hook and
//! prompt tool, Codex's approval requests), decided by the runner's policy
//! as a run in manual mode with no declared files would be. Its Dispatch
//! tools are allowed outright: what they do is ruled inside the core, and
//! an action asks its person there.

use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use runner::model::{Mode, Phase};
use runner::policy::{self, Call, Decision, GateKind, Stage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::live::{Live, say};
use super::role;
use super::store::{self, Conversation};

/// The prefix Claude Code gives the tools of the MCP server named
/// `dispatch`.
const OWN_TOOLS: &str = "mcp__dispatch__";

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
}

/// A decision, in the shape `run.decide` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Decided {
    /// `allow`, `deny`, `pass` or `wait`.
    decision: String,
    reason: Option<String>,
    gate: Option<String>,
}

fn decided(decision: &str, reason: Option<String>, gate: Option<String>) -> Decided {
    Decided {
        decision: decision.into(),
        reason,
        gate,
    }
}

fn note(ctx: &Ctx<'_>, c: &Conversation, text: &str) -> Result<(), RpcError> {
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

fn decide(live: &Live, ctx: &Ctx<'_>, p: &DecideParams) -> Result<Decided, RpcError> {
    let c = role::mine(ctx)?;
    if p.tool.starts_with(OWN_TOOLS) {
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
    if let Some(gate) = &p.gate {
        return answered(ctx, &c, &p.tool, gate);
    }
    let approved = ctx.kernel.read(|conn| store::spec(conn, &c.id))?.approved;
    let dir = std::fs::canonicalize(&live.dir).unwrap_or_else(|_| live.dir.clone());
    let call = Call {
        tool: &p.tool,
        input: &p.input,
        stage,
        phase: Phase::Work,
        mode: Mode::Manual,
        worktree: &dir,
        writes: &[],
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
        Decision::Widen(_) => Ok(decided(
            "deny",
            Some("the Overseer declares no files to widen".into()),
            None,
        )),
        Decision::Gate { kind, body, data } => {
            let ty = match kind {
                GateKind::ToolApproval => "tool-approval",
                GateKind::Scope => "scope",
            };
            let sent = ctx.kernel.call(
                ctx.caller,
                "gate.ask",
                json!({ "type": ty, "body": body, "data": data }),
            )?;
            let gate = sent["message"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            note(ctx, &c, &format!("asked a person ({gate}): {body}"))?;
            Ok(decided("wait", Some(body), Some(gate)))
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
