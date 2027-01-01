//! An action's gate: raised from inside the core only (`gate.ask` refuses
//! an Overseer action or a proposal from any client, so nothing poses as
//! one), and raised afresh when a yes lapsed because what it was shown
//! moved.

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::act::{self, ActParams};
use super::policy::{self, Kind, Mode};
use super::policy_act;

/// A gate to raise for an action.
pub struct Raise<'a> {
    /// The session it is asked as.
    pub caller: Caller,
    pub id: &'a str,
    pub conversation: Option<&'a str>,
    pub summary: &'a str,
    /// The project it resolves to, as the person sees it.
    pub project: Option<Value>,
    pub mode: Mode,
    pub p: &'a ActParams,
}

/// Raise it, and note it on the action. Answers the gate's id.
pub fn raise(kernel: &Kernel, r: &Raise<'_>) -> Result<String, RpcError> {
    let inside = Caller {
        transport: Transport::InProcess,
        ..r.caller
    };
    let decision = policy::of_action(&r.p.kind).map(Kind::name);
    // The gate carries the whole action, so the person sees each part's
    // body and writes and the project it resolves to, not just the line.
    let sent = kernel.call(
        inside,
        "gate.ask",
        json!({ "type": "overseer-action", "body": r.summary,
                "data": { "conversation": r.conversation, "actionId": r.id,
                          "summary": r.summary, "project": r.project, "mode": r.mode,
                          "decision": decision, "action": r.p } }),
    )?;
    let gate = sent["message"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE overseer_actions SET gate = ?2 WHERE id = ?1",
            (r.id, &gate),
        )?;
        Ok(())
    })?;
    Ok(gate)
}

/// Ask again for action `old`, whose yes lapsed: a new action with what
/// holds now, its gate raised as the session that raised `gate` (as
/// `gate.get` gives it) and showing the same project. Answers the new
/// action's id.
pub fn again(kernel: &Kernel, old: &str, gate: &Value, p: &ActParams) -> Result<String, RpcError> {
    let fresh = policy_act::pin(
        kernel,
        ActParams {
            shown: None,
            ..p.clone()
        },
    )?;
    let session = gate["from"]
        .as_str()
        .and_then(|f| f.rsplit_once('/'))
        .map(|(_, s)| s.to_owned())
        .unwrap_or_default();
    let (row, conversation) = kernel.read(|c| {
        let row: Option<i64> = c
            .query_row("SELECT n FROM sessions WHERE id = ?1", [&session], |r| {
                r.get(0)
            })
            .optional()?;
        let conversation: Option<String> = c.query_row(
            "SELECT conversation FROM overseer_actions WHERE id = ?1",
            [old],
            |r| r.get(0),
        )?;
        Ok((row, conversation))
    })?;
    let row = row.ok_or_else(|| {
        RpcError::not_found(format!("session {session}, which asked first, is gone"))
    })?;
    let id = format!("a-{}", kernel::random_hex(4));
    let summary = act::summary(&fresh);
    let now = kernel::now_ms();
    kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO overseer_actions (id, conversation, params, summary, state, at_ms, updated_at_ms, reason)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5,
                     (SELECT reason FROM overseer_actions WHERE id = ?6))",
            (&id, &conversation, serde_json::to_string(&fresh).unwrap_or_default(), &summary, now, old),
        )?;
        Ok(())
    })?;
    let mode = if gate["data"]["mode"] == "ask" {
        Mode::Ask
    } else {
        Mode::Propose
    };
    raise(
        kernel,
        &Raise {
            caller: Caller::session(Transport::InProcess, row),
            id: &id,
            conversation: conversation.as_deref(),
            summary: &summary,
            project: Some(gate["data"]["project"].clone()).filter(|v| !v.is_null()),
            mode,
            p: &fresh,
        },
    )?;
    Ok(id)
}
