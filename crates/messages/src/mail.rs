//! Sending: who a message reaches, and the state each delivery starts in.
//!
//! Behavior kept from today's engine (`packages/protocol/src/engine.ts`): a
//! reply joins its thread and only a participant may reply; a question is
//! answered once, with one of its choices; channels fan out to their
//! members; the sender never gets its own copy; a recipient that is away
//! gets the message held until it returns. Dropped for now: federation,
//! A2A, the urgent quota, the ping-pong breaker, muting and wake requests.

use std::sync::Arc;

use kernel::Write;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use sessions::Sessions;
use sessions::store::{Observed, Session};

use crate::address::{self, Address};
use crate::store::{self, Delivery, DeliveryState, Kind, Message, Via};
use crate::validate::{self, Draft};

/// Who is sending: their address, and their session when they are one.
#[derive(Debug, Clone)]
pub struct Sender {
    pub address: String,
    pub session: Option<Session>,
}

impl Sender {
    /// Whether this sender is a person (the operator), who may decide.
    pub fn is_person(&self) -> bool {
        self.session.is_none()
    }
}

/// What `message.send` answers and `message.sent` carries.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    pub message: Message,
    pub deliveries: Vec<Delivery>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryChanged {
    pub delivery: Delivery,
}

/// Mail, over the session registry.
#[derive(Debug)]
pub struct Mail {
    pub sessions: Arc<Sessions>,
    /// Child terminals whose parent was last told they are blocked, so a
    /// repeated report is not a repeated note.
    pub noted_blocked: std::sync::Mutex<std::collections::HashSet<String>>,
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", kernel::random_hex(8))
}

impl Mail {
    pub fn operator(&self) -> &str {
        &self.sessions.reader.operator
    }

    /// The operator's own address.
    pub fn human(&self) -> String {
        format!("human:{}", self.operator())
    }

    /// One recipient address and its starting state, checked against what
    /// exists here.
    fn resolve_one(&self, w: &Write<'_>, raw: &str) -> Result<(String, DeliveryState), RpcError> {
        match address::parse(raw, "to")? {
            Address::Agent { operator, name } => {
                if operator != self.operator() {
                    return Err(RpcError::not_found(format!(
                        "`{raw}` is another operator's; sessions of other people arrive with the server"
                    )));
                }
                let s = self.sessions.reader.find(w.conn(), &name)?;
                let state = if s.observed == Some(Observed::Ended) {
                    DeliveryState::Held
                } else {
                    DeliveryState::Notified
                };
                Ok((s.address, state))
            }
            Address::Human { handle } if handle == self.operator() => {
                Ok((raw.to_owned(), DeliveryState::Notified))
            }
            Address::Human { .. } => Err(RpcError::not_found(format!(
                "`{raw}` is not this core's operator"
            ))),
            Address::Run { .. } => Err(RpcError::not_found(format!(
                "no run `{raw}`: runs arrive with the runner"
            ))),
            Address::Channel { .. } => unreachable!("channels are expanded first"),
        }
    }

    /// Every recipient, with how it was reached; direct beats channel, the
    /// sender is left out.
    fn resolve(
        &self,
        w: &Write<'_>,
        sender: &str,
        to: &[String],
    ) -> Result<Vec<(String, Via, DeliveryState)>, RpcError> {
        let mut out: Vec<(String, Via, DeliveryState)> = Vec::new();
        let mut add = |address: String, via: Via, state: DeliveryState| {
            if address == sender {
                return;
            }
            match out.iter_mut().find(|(a, ..)| *a == address) {
                Some(existing) if via == Via::Direct => existing.1 = Via::Direct,
                Some(_) => {}
                None => out.push((address, via, state)),
            }
        };
        for raw in to {
            if let Address::Channel { name } = address::parse(raw, "to")? {
                let members = store::channel_members(w.conn(), &name)?
                    .ok_or_else(|| RpcError::not_found(format!("no channel `{name}`")))?;
                for member in members {
                    // A member that is gone no longer gets the channel's mail.
                    if let Ok((address, state)) = self.resolve_one(w, &member) {
                        add(address, Via::Channel, state);
                    }
                }
            } else {
                let (address, state) = self.resolve_one(w, raw)?;
                add(address, Via::Direct, state);
            }
        }
        Ok(out)
    }

    /// Check a reply against what it replies to; returns the thread.
    fn reply_thread(
        w: &Write<'_>,
        sender: &Sender,
        draft: &Draft,
        kind: Kind,
    ) -> Result<Option<Message>, RpcError> {
        let Some(target_id) = &draft.reply_to else {
            return Ok(None);
        };
        let missing = || RpcError::not_found(format!("no message `{target_id}`"));
        let target = store::get_message(w.conn(), target_id)?.ok_or_else(missing)?;
        if !sender.is_person() && !store::participates(w.conn(), &target.thread, &sender.address)? {
            return Err(missing());
        }
        if kind == Kind::Answer {
            if crate::gates::gate_type(&target).is_some() && !sender.is_person() {
                return Err(sessions::tokens::forbidden(
                    "only a person answers a gate; use `gate.answer`",
                ));
            }
            if !matches!(target.kind, Kind::Question | Kind::Handoff) {
                return Err(RpcError::invalid_params(
                    "replyTo: an answer replies to a question or a handoff",
                ));
            }
            if store::is_answered(w.conn(), &target.id)? {
                return Err(RpcError::conflict(format!(
                    "{} is already answered",
                    target.id
                )));
            }
            match (&target.choices, &draft.choice) {
                (Some(choices), Some(choice)) if !choices.contains(choice) => {
                    return Err(RpcError::invalid_params(format!(
                        "choice: one of {}",
                        choices.join(", ")
                    )));
                }
                (Some(choices), None) => {
                    return Err(RpcError::invalid_params(format!(
                        "choice: pick one of {}",
                        choices.join(", ")
                    )));
                }
                _ => {}
            }
        }
        Ok(Some(target))
    }

    /// Send a message inside `w`.
    pub fn send(
        &self,
        w: &mut Write<'_>,
        sender: &Sender,
        draft: &Draft,
    ) -> Result<Sent, RpcError> {
        let (kind, choices) = validate::check(draft)?;
        let target = Self::reply_thread(w, sender, draft, kind)?;
        let recipients = self.resolve(w, &sender.address, &draft.to)?;
        let id = new_id("m");
        let now = kernel::now_ms();
        let message = Message {
            thread: target
                .as_ref()
                .map_or_else(|| id.clone(), |t| t.thread.clone()),
            id,
            reply_to: draft.reply_to.clone(),
            from: sender.address.clone(),
            to: draft.to.clone(),
            kind,
            body: draft.body.clone(),
            data: draft.data.clone(),
            urgent: draft.urgent,
            blocking: draft.blocking,
            choices,
            choice: draft.choice.clone(),
            created_at_ms: now,
        };
        store::insert_message(w.conn(), &message)?;
        let mut deliveries = Vec::new();
        for (recipient, via, state) in recipients {
            let delivery = Delivery {
                id: new_id("d"),
                message: message.id.clone(),
                recipient,
                via,
                state,
                updated_at_ms: now,
            };
            store::insert_delivery(w.conn(), &delivery)?;
            deliveries.push(delivery);
        }
        let sent = Sent {
            message,
            deliveries,
        };
        w.emit("message.sent", &sent)?;
        if let Some(question) = target.filter(|_| kind == Kind::Answer) {
            for d in store::deliveries_of(w.conn(), &question.id)? {
                self.set_state(w, &d.id, DeliveryState::Answered)?;
            }
            // A person answered a gate: the session that asked goes on.
            if crate::gates::gate_type(&question).is_some()
                && let Some((_, id)) = question.from.rsplit_once('/')
            {
                self.sessions.unblock(w, id, &question.id)?;
            }
        }
        Ok(sent)
    }

    /// Move a delivery and announce it, when it changes.
    pub fn set_state(
        &self,
        w: &mut Write<'_>,
        id: &str,
        state: DeliveryState,
    ) -> Result<(), RpcError> {
        if store::set_state(w.conn(), id, state, kernel::now_ms())?
            && let Some(delivery) = store::get_delivery(w.conn(), id)?
        {
            w.emit("delivery.changed", &DeliveryChanged { delivery })?;
        }
        Ok(())
    }
}

impl sessions::SessionHook for Mail {
    /// Mail held while a session was away arrives now.
    fn returned(&self, w: &mut Write<'_>, session: &Session) -> Result<(), RpcError> {
        let held = store::inbox(
            w.conn(),
            &session.address,
            &[DeliveryState::Held],
            usize::MAX,
        )?;
        for d in held {
            self.set_state(w, &d.id, DeliveryState::Notified)?;
        }
        Ok(())
    }
}
