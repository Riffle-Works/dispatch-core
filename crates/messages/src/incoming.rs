//! Mail from a teammate's core, delivered here: the core that applied the
//! shared line hands over a message it has already checked was addressed
//! to one of its own sessions (or its person), with a sender address it
//! built from the device the line verified.

use kernel::Write;
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::mail::{Sent, new_id, set_state};
use crate::store::{self, Delivery, DeliveryState, Kind, Message, Origin, Via};
use crate::validate::{self, Draft};

/// A teammate's message, ready to deliver.
#[derive(Debug, Clone)]
pub struct Incoming {
    /// The sender's address, made by the receiving core from the verified
    /// device: never anything the sender wrote.
    pub from: String,
    /// The sending device's name on the team's list.
    pub who: Option<String>,
    /// Who here it is for.
    pub recipient: String,
    /// The recipient's session has ended: hold it until it returns.
    pub held: bool,
    pub kind: Kind,
    pub body: String,
    pub data: Option<Value>,
    pub urgent: bool,
    pub blocking: bool,
    pub choices: Option<Vec<String>>,
    pub choice: Option<String>,
    /// The message here it replies to, already resolved by the caller.
    pub reply_to: Option<String>,
    /// Its deadline, as its sender set it.
    pub expires_at_ms: Option<i64>,
}

/// Whether an answer may answer `target`: an open question or handoff
/// that is no gate (only a person here answers those), with one of its
/// choices when it has any.
fn answers(
    w: &Write<'_>,
    target: Option<&Message>,
    choice: Option<&String>,
) -> Result<bool, RpcError> {
    let Some(target) = target else {
        return Ok(false);
    };
    if !matches!(target.kind, Kind::Question | Kind::Handoff)
        || crate::gates::gate_type(target).is_some()
        || store::is_answered(w.conn(), &target.id)?
    {
        return Ok(false);
    }
    Ok(match (&target.choices, choice) {
        (Some(choices), Some(choice)) => choices.contains(choice),
        (Some(_), None) => false,
        (None, _) => true,
    })
}

/// Deliver a teammate's message to one recipient here. It joins the thread
/// of the message it replies to. An answer that cannot answer what it
/// replies to arrives as a plain message, and a message shaped like a gate
/// arrives as a plain one too: only this core's own sessions ask for gates.
pub fn receive(w: &mut Write<'_>, incoming: Incoming) -> Result<Sent, RpcError> {
    let target = match &incoming.reply_to {
        Some(id) => store::get_message(w.conn(), id)?,
        None => None,
    };
    let mut kind = incoming.kind;
    let mut choice = incoming.choice;
    let choices = incoming.choices;
    let blocking = incoming.blocking;
    if kind == Kind::Answer && !answers(w, target.as_ref(), choice.as_ref())? {
        kind = Kind::Message;
    }
    if kind != Kind::Answer {
        choice = None;
    }
    let kept = crate::fence::plain(kind, incoming.data.as_ref(), choices, blocking);
    let (kind, choices, blocking) = (kept.kind, kept.choices, kept.blocking);
    let draft = Draft {
        to: vec![incoming.recipient.clone()],
        body: incoming.body,
        kind: Some(kind),
        reply_to: target.as_ref().map(|t| t.id.clone()),
        data: incoming.data,
        urgent: incoming.urgent,
        blocking,
        choices,
        choice,
        ..Draft::default()
    };
    let (kind, choices) = validate::check(&draft)?;
    let id = new_id("m");
    let now = kernel::now_ms();
    let message = Message {
        thread: target
            .as_ref()
            .map_or_else(|| id.clone(), |t| t.thread.clone()),
        id,
        reply_to: draft.reply_to.clone(),
        from: incoming.from.clone(),
        to: draft.to.clone(),
        kind,
        body: draft.body,
        data: draft.data,
        // A teammate's `urgent` comes from one hourly quota for their whole
        // device: their core names its own senders.
        urgent: draft.urgent
            && crate::wake::grant_urgent(w.conn(), &incoming.from, Some(Origin::Team), now)?,
        blocking: draft.blocking,
        choices,
        choice: draft.choice,
        created_at_ms: now,
        who: incoming.who,
        expires_at_ms: incoming.expires_at_ms,
        origin: Some(Origin::Team),
    };
    store::insert_message(w.conn(), &message)?;
    let delivery = Delivery {
        id: new_id("d"),
        message: message.id.clone(),
        recipient: incoming.recipient,
        via: Via::Direct,
        state: if incoming.held {
            DeliveryState::Held
        } else {
            DeliveryState::Notified
        },
        updated_at_ms: now,
        reason: None,
    };
    store::insert_delivery(w.conn(), &delivery)?;
    let sent = Sent {
        message,
        deliveries: vec![delivery],
        urgent_refused: false,
    };
    w.emit("message.sent", &sent)?;
    crate::wait::ring();
    if kind == Kind::Answer
        && let Some(question) = target
    {
        for d in store::deliveries_of(w.conn(), &question.id)? {
            set_state(w, &d.id, DeliveryState::Answered)?;
        }
    }
    Ok(sent)
}

/// A message this core sent a teammate never arrived: the shared line
/// refused it. Its delivery to `recipient` is marked failed with `reason`,
/// and `delivery.changed` says so.
pub fn fail(
    w: &mut Write<'_>,
    message: &str,
    recipient: &str,
    reason: &str,
) -> Result<(), RpcError> {
    if let Some(id) = store::fail(w.conn(), message, recipient, reason, kernel::now_ms())?
        && let Some(delivery) = store::get_delivery(w.conn(), &id)?
    {
        w.emit(
            "delivery.changed",
            &crate::mail::DeliveryChanged { delivery },
        )?;
        crate::wait::ring();
    }
    Ok(())
}

/// A notice from the core itself to `recipient` here.
pub fn notice(
    w: &mut Write<'_>,
    recipient: &str,
    body: &str,
    data: Option<Value>,
) -> Result<(), RpcError> {
    post(w, None, recipient, body, data)
}

/// A notice from the core to `recipient`, in the thread of `about`.
pub(crate) fn notice_in(
    w: &mut Write<'_>,
    about: &Message,
    recipient: &str,
    body: &str,
    data: Option<Value>,
) -> Result<(), RpcError> {
    post(w, Some(about), recipient, body, data)
}

fn post(
    w: &mut Write<'_>,
    about: Option<&Message>,
    recipient: &str,
    body: &str,
    data: Option<Value>,
) -> Result<(), RpcError> {
    let id = new_id("m");
    let now = kernel::now_ms();
    let message = Message {
        thread: about.map_or_else(|| id.clone(), |m| m.thread.clone()),
        id,
        reply_to: about.map(|m| m.id.clone()),
        from: crate::address::SYSTEM.to_owned(),
        to: vec![recipient.to_owned()],
        kind: Kind::Notice,
        body: body.to_owned(),
        data,
        urgent: false,
        blocking: false,
        choices: None,
        choice: None,
        created_at_ms: now,
        who: None,
        expires_at_ms: None,
        origin: None,
    };
    store::insert_message(w.conn(), &message)?;
    let delivery = Delivery {
        id: new_id("d"),
        message: message.id.clone(),
        recipient: recipient.to_owned(),
        via: Via::Direct,
        state: DeliveryState::Notified,
        updated_at_ms: now,
        reason: None,
    };
    store::insert_delivery(w.conn(), &delivery)?;
    w.emit(
        "message.sent",
        &Sent {
            message,
            deliveries: vec![delivery],
            urgent_refused: false,
        },
    )?;
    Ok(())
}
