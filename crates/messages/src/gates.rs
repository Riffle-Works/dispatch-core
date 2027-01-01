//! Gates: a blocking question from a session to a person, with typed data.
//!
//! A gate is a `question` message with `blocking` set and `data.type` naming
//! one of today's gate types. Asking one makes the session `blocked`,
//! waiting on it; only a person at the decide tier can answer it, and the
//! answer sets the session working again. A session's own reply to a gate
//! is refused.

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use terminals::status::{BlockedOn, Status, StatusState};

use crate::mail::{Mail, Sent};
use crate::store::{self, Kind, Message};
use crate::validate::Draft;

/// A gate's type, and what its data must hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GateType {
    /// A tool call that needs approval: `tool` and `input`.
    ToolApproval,
    /// Writing outside the run's worktree: `paths` and `reason`. A task's
    /// declared files never raise one; they are advisory.
    Scope,
    /// Waking a session: `target` and `message`.
    Wake,
    /// A new agent asking to join: `agent` and `client`.
    AgentRegistration,
    /// An action the Overseer proposes: `conversation`, `actionId`, `summary`.
    OverseerAction,
    /// Setting up a cloud machine, or joining it to teams: `shown`, the
    /// machine, its host, the sign-ins that go and the teams it joins.
    CloudSetup,
    /// The Overseer reading a file outside the projects: `tool`, `path` (the
    /// file, symlinks resolved) and `folder`.
    FileRead,
}

impl GateType {
    fn required(self) -> &'static [&'static str] {
        match self {
            GateType::ToolApproval => &["tool", "input"],
            GateType::Scope => &["paths", "reason"],
            GateType::Wake => &["target", "message"],
            GateType::AgentRegistration => &["agent", "client"],
            GateType::OverseerAction => &["conversation", "actionId", "summary"],
            GateType::CloudSetup => &["shown"],
            GateType::FileRead => &["tool", "path", "folder"],
        }
    }

    fn choices(self) -> &'static [&'static str] {
        match self {
            GateType::ToolApproval => &["approve", "approve-session", "deny"],
            GateType::Scope => &["grant", "deny"],
            GateType::FileRead => &["approve", "approve-folder", "deny"],
            _ => &["approve", "deny"],
        }
    }

    fn blocked_on(self) -> BlockedOn {
        match self {
            GateType::ToolApproval
            | GateType::Scope
            | GateType::AgentRegistration
            | GateType::FileRead => BlockedOn::Permission,
            GateType::Wake | GateType::OverseerAction | GateType::CloudSetup => BlockedOn::Question,
        }
    }

    /// Whether the gate holds a tool call open: it means nothing once the
    /// session that asked is gone.
    pub fn holds_a_call(self) -> bool {
        matches!(
            self,
            GateType::ToolApproval | GateType::Scope | GateType::FileRead
        )
    }

    fn name(self) -> String {
        crate::store::text(&self)
    }
}

/// The gate type a message carries, if it is a gate.
pub fn gate_type(m: &Message) -> Option<GateType> {
    if !matches!(m.kind, Kind::Question | Kind::Handoff) {
        return None;
    }
    let ty = m.data.as_ref()?.get("type")?.as_str()?;
    serde_json::from_value(Value::from(ty)).ok()
}

/// Check a gate's data against its type.
pub fn check_data(ty: GateType, data: &Map<String, Value>) -> Result<(), RpcError> {
    if let Some(missing) = ty.required().iter().find(|k| !data.contains_key(**k)) {
        return Err(RpcError::invalid_params(format!(
            "data: a `{}` gate needs `{missing}`",
            ty.name()
        )));
    }
    if ty == GateType::Scope
        && !data["paths"]
            .as_array()
            .is_some_and(|p| p.iter().all(Value::is_string))
    {
        return Err(RpcError::invalid_params("data: `paths` is a list of paths"));
    }
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AskParams {
    /// What kind of decision this is.
    r#type: GateType,
    /// The question, for the person.
    body: String,
    /// The gate's typed data (see `type`).
    data: Map<String, Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AnswerParams {
    /// The gate's message id.
    gate: String,
    /// One of the gate's choices.
    choice: String,
    /// A note with the answer.
    body: Option<String>,
    /// Why the core itself closes the gate, which no longer needs a person:
    /// the answer is the core's, never theirs. Only in-process callers may
    /// set it.
    #[serde(default)]
    #[schemars(skip)]
    withdrawn: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GetParams {
    /// The gate's message id.
    gate: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Gate {
    gate: Message,
    /// The answer, once a person gave one.
    answer: Option<Message>,
}

impl Mail {
    fn ask(
        &self,
        w: &mut kernel::Write<'_>,
        caller: kernel::methods::Caller,
        p: AskParams,
    ) -> Result<Sent, RpcError> {
        // Only cloud setup raises its gate, from inside the core: a client's
        // gate.ask could show one thing and carry another.
        let inside = caller.transport == kernel::methods::Transport::InProcess;
        if p.r#type == GateType::CloudSetup && !inside {
            return Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                "a cloud-setup gate is raised by `cloud.add` or `cloud.join`, not asked for",
            ));
        }
        // Likewise a file the Overseer wants to read: its yes is for the
        // path the core resolved.
        if p.r#type == GateType::FileRead && !inside {
            return Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                "a file-read gate is raised by the Overseer's own Read, not asked for",
            ));
        }
        // Likewise an Overseer's action and a manager's proposal: only the
        // core raises them, so nothing in Needs you poses as one.
        let poses = p
            .data
            .get("mode")
            .and_then(Value::as_str)
            .is_some_and(|m| matches!(m, "propose" | "ask"));
        if !inside && (p.r#type == GateType::OverseerAction || poses) {
            return Err(RpcError::new(
                kernel::rpc::ErrorKind::Forbidden,
                "an Overseer action or proposal is raised by `overseer.act`, not asked for",
            ));
        }
        let sender = self.sender(w.conn(), caller)?;
        let Some(session) = sender.session.clone() else {
            return Err(RpcError::invalid_params(
                "gates are asked by sessions; the operator decides them",
            ));
        };
        check_data(p.r#type, &p.data)?;
        let mut data = p.data;
        data.insert("type".into(), Value::from(p.r#type.name()));
        let draft = Draft {
            to: vec![self.human()],
            body: p.body.clone(),
            kind: Some(Kind::Question),
            data: Some(Value::Object(data)),
            blocking: true,
            choices: Some(p.r#type.choices().iter().map(|c| (*c).to_owned()).collect()),
            ..Draft::default()
        };
        let sent = self.send(w, &sender, &draft)?;
        let status = Status {
            state: StatusState::Blocked,
            kind: Some(p.r#type.blocked_on()),
            progress: None,
            message: p.body.lines().next().map(str::to_owned),
            app: session.status.and_then(|s| s.app),
        };
        self.sessions
            .block(w, &session.id, &sent.message.id, &status)?;
        Ok(sent)
    }

    /// The session `session` ended: the tool calls it held open on a
    /// person can never go on, so its open tool-approval and scope gates are
    /// answered `deny` by the core, saying why. A gate about something
    /// that outlives the asker (an Overseer action, a wake) stays.
    pub(crate) fn withdraw(
        &self,
        w: &mut kernel::Write<'_>,
        session: &sessions::store::Session,
    ) -> Result<(), RpcError> {
        let gates = store::open_questions_from(w.conn(), &session.address)?;
        for gate in gates {
            if !gate_type(&gate).is_some_and(GateType::holds_a_call) {
                continue;
            }
            let draft = Draft {
                to: vec![gate.from.clone()],
                body: format!(
                    "Withdrawn: session {} ended before a person answered.",
                    session.id
                ),
                kind: Some(Kind::Answer),
                reply_to: Some(gate.id.clone()),
                choice: Some("deny".into()),
                ..Draft::default()
            };
            self.send(w, &crate::mail::Sender::system(), &draft)?;
        }
        Ok(())
    }

    /// When the core starts: the open tool-approval and scope gates of
    /// every session that is gone (it ended, or its terminal did) are
    /// withdrawn, as when a session ends. A core that died with them open
    /// never withdrew them. Answers how many sessions had some.
    pub fn withdraw_gone(&self, w: &mut kernel::Write<'_>) -> Result<usize, RpcError> {
        let open = store::open_questions(w.conn())?;
        if open.is_empty() {
            return Ok(0);
        }
        let mut withdrawn = 0;
        for session in self.sessions.reader.list(w.conn())? {
            if !open.iter().any(|q| q.from == session.address) {
                continue;
            }
            let terminal_ended = match &session.terminal {
                Some(t) => terminals::store::get(w.conn(), t)?
                    .is_none_or(|t| t.state == terminals::store::State::Ended),
                None => false,
            };
            if session.ended_at_ms.is_some() || terminal_ended {
                self.withdraw(w, &session)?;
                withdrawn += 1;
            }
        }
        Ok(withdrawn)
    }

    fn answer(
        &self,
        w: &mut kernel::Write<'_>,
        caller: kernel::methods::Caller,
        p: AnswerParams,
    ) -> Result<Sent, RpcError> {
        let sender = self.sender(w.conn(), caller)?;
        let gate = store::get_message(w.conn(), &p.gate)?
            .filter(|m| gate_type(m).is_some())
            .ok_or_else(|| RpcError::not_found(format!("no gate `{}`", p.gate)))?;
        if let Some(why) = &p.withdrawn {
            if caller.transport != kernel::methods::Transport::InProcess {
                return Err(RpcError::invalid_params("unknown field `withdrawn`"));
            }
            return self.withdraw_one(w, &gate, Some("deny"), why);
        }
        let draft = Draft {
            to: vec![gate.from.clone()],
            body: p.body.unwrap_or_else(|| p.choice.clone()),
            kind: Some(Kind::Answer),
            reply_to: Some(gate.id.clone()),
            choice: Some(p.choice),
            ..Draft::default()
        };
        self.send(w, &sender, &draft)
    }
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let ask = mail.clone();
    table.add(
        method(
            "gate.ask",
            "Ask a person to decide something you cannot go on without.\n\n\
             Sends a blocking question with typed data to the operator. Your session is \
             `blocked`, waiting on it, until a person answers with `gate.answer`.",
            move |ctx, p: AskParams| ctx.kernel.write(|w| ask.ask(w, ctx.caller, p)),
        )
        .access(Access::Session),
    );
    let answer = mail.clone();
    table.add(
        method(
            "gate.answer",
            "Decide a gate: answer it with one of its choices.\n\n\
             Only a person may; the session that asked is working again.",
            move |ctx, p: AnswerParams| ctx.kernel.write(|w| answer.answer(w, ctx.caller, p)),
        )
        .positional(&["gate", "choice"])
        .access(Access::Decide),
    );
    let get = mail.clone();
    table.add(
        method(
            "gate.get",
            "Show a gate and its answer, once there is one.",
            move |ctx, p: GetParams| {
                ctx.kernel.read(|c| {
                    let sender = get.sender(c, ctx.caller)?;
                    let missing = || RpcError::not_found(format!("no gate `{}`", p.gate));
                    let gate = store::get_message(c, &p.gate)?
                        .filter(|m| gate_type(m).is_some())
                        .ok_or_else(missing)?;
                    if !sender.is_person() && gate.from != sender.address {
                        return Err(missing());
                    }
                    let answer = store::thread_messages(c, &gate.thread)?
                        .into_iter()
                        .find(|m| {
                            m.kind == Kind::Answer && m.reply_to.as_deref() == Some(&gate.id)
                        });
                    Ok(Gate { gate, answer })
                })
            },
        )
        .reads()
        .positional(&["gate"])
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_needs_the_data_its_type_names() {
        let data = |v: Value| v.as_object().cloned().unwrap();
        assert!(
            check_data(
                GateType::Scope,
                &data(serde_json::json!({ "paths": ["a"], "reason": "x" }))
            )
            .is_ok()
        );
        assert!(
            check_data(
                GateType::Scope,
                &data(serde_json::json!({ "paths": "a", "reason": "x" }))
            )
            .is_err()
        );
        assert!(
            check_data(
                GateType::ToolApproval,
                &data(serde_json::json!({ "tool": "Bash" }))
            )
            .is_err()
        );
    }
}
