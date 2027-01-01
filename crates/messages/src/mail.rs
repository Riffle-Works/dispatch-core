//! Sending: who a message reaches, and the state each delivery starts in.
//!
//! Behavior kept from today's engine (`packages/protocol/src/engine.ts`): a
//! reply joins its thread and only a participant may reply; a question is
//! answered once, with one of its choices; channels fan out to their
//! members; the sender never gets its own copy; a recipient that is away
//! gets the message held until it returns. Since rebuilt here in their own
//! files: the urgent quota and waking (`wake`), the ping-pong breaker
//! (`breaker`). Still dropped: federation, A2A (a gateway's job, see
//! `gateway`) and muting.

use std::sync::Arc;

use kernel::Write;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use sessions::Sessions;
use sessions::store::{Observed, Session};

use crate::address::{self, Address};
use crate::store::{self, Delivery, DeliveryState, Kind, Message, Origin, Via};
use crate::validate::{self, Draft};
pub use crate::who::{Kin, Remote, Sender};

/// What `message.send` answers and `message.sent` carries.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    pub message: Message,
    pub deliveries: Vec<Delivery>,
    /// The sender asked for `urgent` past its hourly quota: the message
    /// went as plain mail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub urgent_refused: bool,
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
    /// Where mail to teammates on other cores goes; none until set.
    pub remote: std::sync::OnceLock<Arc<dyn Remote>>,
    /// Who knows which sessions are one agent's; none until set.
    pub kin: std::sync::OnceLock<Arc<dyn Kin>>,
}

/// One recipient of a message: its address, how it was reached, the state
/// its delivery starts in, and whether it is on a teammate's core.
struct Recipient {
    address: String,
    via: Via,
    state: DeliveryState,
    remote: bool,
}

pub(crate) fn new_id(prefix: &str) -> String {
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
            Address::Run { id } => {
                let known = match self.kin.get() {
                    Some(kin) => kin.run_known(w.conn(), &id)?,
                    None => false,
                };
                if known {
                    Ok((raw.to_owned(), DeliveryState::Notified))
                } else {
                    Err(RpcError::not_found(format!(
                        "no run `{raw}` whose agent can be reached"
                    )))
                }
            }
            Address::Ext { gateway, name } => {
                let holder =
                    crate::gateway::holder(w.conn(), &gateway, &name)?.ok_or_else(|| {
                        RpcError::not_found(format!("no gateway speaks for `{raw}`"))
                            .hint("`gateway.list` shows who can be reached through a gateway.")
                    })?;
                // Delivered to the gateway's session; the message's `to`
                // says who it is for.
                let s = self.sessions.reader.find(w.conn(), &holder)?;
                let state = if s.observed == Some(Observed::Ended) {
                    DeliveryState::Held
                } else {
                    DeliveryState::Notified
                };
                Ok((s.address, state))
            }
            Address::Channel { .. } => unreachable!("channels are expanded first"),
        }
    }

    /// Set who knows which sessions are one agent's.
    pub fn set_kin(&self, kin: Arc<dyn Kin>) {
        let _ = self.kin.set(kin);
    }

    /// Set where mail to teammates on other cores goes.
    pub fn set_remote(&self, remote: Arc<dyn Remote>) {
        let _ = self.remote.set(remote);
    }

    /// Every recipient, with how it was reached; direct beats channel, the
    /// sender is left out. A teammate's address is reached only directly,
    /// never through a channel.
    fn resolve(
        &self,
        w: &Write<'_>,
        sender: &str,
        to: &[String],
    ) -> Result<Vec<Recipient>, RpcError> {
        let mut out: Vec<Recipient> = Vec::new();
        let mut add = |address: String, via: Via, state: DeliveryState, remote: bool| {
            if address == sender {
                return;
            }
            match out.iter_mut().find(|r| r.address == address) {
                Some(existing) if via == Via::Direct => existing.via = Via::Direct,
                Some(_) => {}
                None => out.push(Recipient {
                    address,
                    via,
                    state,
                    remote,
                }),
            }
        };
        for raw in to {
            if let Some(remote) = self.remote.get()
                && let Some(state) = remote.recipient(w.conn(), raw)?
            {
                add(raw.clone(), Via::Direct, state, true);
                continue;
            }
            if let Address::Channel { name } = address::parse(raw, "to")? {
                let members = store::channel_members(w.conn(), &name)?
                    .ok_or_else(|| RpcError::not_found(format!("no channel `{name}`")))?;
                for member in members {
                    // A member that is gone no longer gets the channel's mail.
                    if let Ok((address, state)) = self.resolve_one(w, &member) {
                        add(address, Via::Channel, state, false);
                    }
                }
            } else {
                let (address, state) = self.resolve_one(w, raw)?;
                add(address, Via::Direct, state, false);
            }
        }
        Ok(out)
    }

    /// Who a message is from, and where it was written when not here: the
    /// sender, or, for a gateway's session that says so (`as`), the name
    /// it speaks as. Only the session holding a gateway speaks as its names.
    fn speaking(
        w: &Write<'_>,
        sender: &Sender,
        draft: &Draft,
    ) -> Result<(String, Option<Origin>), RpcError> {
        let Some(name) = &draft.speaking_as else {
            return Ok((sender.address.clone(), None));
        };
        let Address::Ext { gateway, name: who } = address::parse(name, "as")? else {
            return Err(RpcError::invalid_params(
                "as: a gateway speaks as ext:<gateway>/<name>",
            ));
        };
        let holder = crate::gateway::holder(w.conn(), &gateway, &who)?;
        let mine = sender.session.as_ref().map(|s| s.id.as_str());
        if holder.is_none() || holder.as_deref() != mine {
            return Err(sessions::tokens::forbidden(format!(
                "`{}` does not speak for `{name}`: only the session holding its gateway does",
                sender.address
            )));
        }
        Ok((name.clone(), Some(Origin::Gateway)))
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
        if !sender.is_person() && !sender.participates(w.conn(), &target.thread)? {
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
                return Err(crate::withdraw::answered(w.conn(), &target)?);
            }
            let withdrawal = crate::withdraw::is_withdrawal(sender, draft);
            match (&target.choices, &draft.choice) {
                (Some(choices), Some(choice)) if !choices.contains(choice) => {
                    return Err(RpcError::invalid_params(format!(
                        "choice: one of {}",
                        choices.join(", ")
                    )));
                }
                (Some(choices), None) if !withdrawal => {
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
        let (from, origin) = Self::speaking(w, sender, draft)?;
        // What a gateway brings in stays plain: never a gate, never a notice.
        let (kind, choices, blocking) = if origin.is_some() {
            let kept = crate::fence::plain(kind, draft.data.as_ref(), choices, draft.blocking);
            (kept.kind, kept.choices, kept.blocking)
        } else {
            (kind, choices, draft.blocking)
        };
        if let Some(key) = &draft.key
            && let Some(first) = crate::deadline::sent_under(w.conn(), &from, key)?
        {
            // Sent before under this key: the first message, nothing new.
            return Ok(first);
        }
        validate::deadline(draft.expires_at_ms, kernel::now_ms())?;
        let target = Self::reply_thread(w, sender, draft, kind)?;
        let recipients = match self.resolve(w, &sender.address, &draft.to) {
            // The session that asked a gate was forgotten: the answer still
            // counts for what the gate is about, with no one to deliver it to.
            Err(e) if e.kind == ErrorKind::NotFound && answers_its_gate(target.as_ref(), draft) => {
                Vec::new()
            }
            found => found?,
        };
        if origin.is_some() && recipients.iter().any(|r| r.remote) {
            return Err(RpcError::invalid_params(
                "to: a gateway's name does not write to a teammate's core yet",
            ));
        }
        let id = new_id("m");
        let now = kernel::now_ms();
        let urgent = draft.urgent && crate::wake::grant_urgent(w.conn(), &from, origin, now)?;
        let message = Message {
            thread: target
                .as_ref()
                .map_or_else(|| id.clone(), |t| t.thread.clone()),
            id,
            reply_to: draft.reply_to.clone(),
            from,
            to: draft.to.clone(),
            kind,
            body: draft.body.clone(),
            data: draft.data.clone(),
            urgent,
            blocking,
            choices,
            choice: draft.choice.clone(),
            created_at_ms: now,
            who: None,
            expires_at_ms: draft.expires_at_ms,
            origin,
        };
        store::insert_message(w.conn(), &message)?;
        if let Some(key) = &draft.key {
            crate::deadline::set_key(w.conn(), &message.id, key)?;
        }
        let mut deliveries = Vec::new();
        for r in recipients {
            if r.remote
                && let Some(remote) = self.remote.get()
            {
                remote.send(w.conn(), sender, &message, &r.address)?;
            }
            let delivery = Delivery {
                id: new_id("d"),
                message: message.id.clone(),
                recipient: r.address,
                via: r.via,
                state: r.state,
                updated_at_ms: now,
                reason: None,
            };
            store::insert_delivery(w.conn(), &delivery)?;
            deliveries.push(delivery);
        }
        let sent = Sent {
            message,
            deliveries,
            urgent_refused: draft.urgent && !urgent,
        };
        w.emit("message.sent", &sent)?;
        crate::wait::ring();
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
        set_state(w, id, state)
    }
}

/// Whether `draft`, a reply to `target`, answers a gate to the one that
/// asked it alone.
fn answers_its_gate(target: Option<&Message>, draft: &Draft) -> bool {
    draft.kind == Some(Kind::Answer)
        && target
            .is_some_and(|t| crate::gates::gate_type(t).is_some() && draft.to == [t.from.as_str()])
}

/// Move a delivery and announce it, when it changes.
pub(crate) fn set_state(w: &mut Write<'_>, id: &str, state: DeliveryState) -> Result<(), RpcError> {
    if store::set_state(w.conn(), id, state, kernel::now_ms())?
        && let Some(delivery) = store::get_delivery(w.conn(), id)?
    {
        w.emit("delivery.changed", &DeliveryChanged { delivery })?;
        crate::wait::ring();
    }
    Ok(())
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

    /// The registry's clock: deliveries past their deadline expire.
    fn tick(&self, w: &mut Write<'_>) -> Result<(), RpcError> {
        crate::deadline::expire(self, w, kernel::now_ms())
    }
}
