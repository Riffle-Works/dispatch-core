//! The `message.*` methods.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::methods::{Access, Caller, MethodTable, event, method};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mail::{DeliveryChanged, Mail, Sender, Sent};
use crate::store::{self, Delivery, DeliveryState, Kind, Message};
use crate::validate::Draft;
use crate::wait::MAX_WAIT_MS;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReplyParams {
    /// The message to reply to; the reply goes to its sender.
    message: String,
    body: String,
    /// For a question with choices: the one picked.
    choice: Option<String>,
    data: Option<serde_json::Value>,
    /// For a gateway's session only: the name it speaks as,
    /// `ext:<gateway>/<name>`.
    #[serde(rename = "as")]
    speaking_as: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InboxParams {
    /// Whose inbox. A session reads only its own and leaves this out; the
    /// operator's own is `human:<operator>`, the default for the operator.
    recipient: Option<String>,
    /// Which deliveries (default: `held` and `notified`, the unread ones).
    state: Option<Vec<DeliveryState>>,
    /// At most this many, newest first (default 50).
    limit: Option<usize>,
    /// Mark what is returned as read.
    #[serde(default)]
    mark_read: bool,
    /// With nothing to return, hold the call up to this long (50000 at
    /// most) for mail to come, instead of answering empty at once.
    wait_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ThreadParams {
    /// Any message in the thread.
    message: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub delivery: Delivery,
    pub message: Message,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Inbox {
    recipient: String,
    items: Vec<Item>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Thread {
    thread: String,
    messages: Vec<Message>,
}

pub const UNREAD: [DeliveryState; 2] = [DeliveryState::Held, DeliveryState::Notified];

impl Mail {
    /// The caller as a sender: its session, or the operator in person.
    pub fn sender(&self, conn: &Connection, caller: Caller) -> Result<Sender, RpcError> {
        Ok(match self.sessions.caller(conn, caller)? {
            Some(s) => Sender {
                address: s.address.clone(),
                also: match self.kin.get() {
                    Some(kin) => kin.aliases(conn, &s)?,
                    None => Vec::new(),
                },
                session: Some(s),
            },
            None => Sender {
                address: self.human(),
                session: None,
                also: Vec::new(),
            },
        })
    }

    /// The inbox a call is about: a session's own, or the one the operator names.
    fn recipient(sender: &Sender, named: Option<&str>) -> Result<String, RpcError> {
        match (named, &sender.session) {
            (None, _) => Ok(sender.address.clone()),
            (Some(named), Some(_)) if !sender.is(named) => Err(sessions::tokens::forbidden(
                format!("`{}` may not read `{named}`'s mail", sender.address),
            )),
            (Some(named), _) => Ok(named.to_owned()),
        }
    }

    /// Refuse a session's reply in a thread whose loop is cut, telling
    /// this core's person the first time. Its own write, so the notice
    /// stays when the reply is refused.
    fn unless_cut(
        &self,
        ctx: &kernel::methods::Ctx<'_>,
        reply_to: Option<&str>,
    ) -> Result<(), RpcError> {
        let cut = ctx.kernel.write(|w| {
            let sender = self.sender(w.conn(), ctx.caller)?;
            crate::breaker::check(w, self.operator(), &sender, reply_to)
        })?;
        cut.map_or(Ok(()), Err)
    }

    /// Read the inbox a call is about; with `waitMs` and nothing there,
    /// held until mail comes or the time is up.
    fn read_inbox(
        &self,
        ctx: &kernel::methods::Ctx<'_>,
        p: &InboxParams,
    ) -> Result<Inbox, RpcError> {
        let read = || {
            ctx.kernel.write(|w| {
                let sender = self.sender(w.conn(), ctx.caller)?;
                let recipient = Mail::recipient(&sender, p.recipient.as_deref())?;
                let states = p.state.clone().unwrap_or_else(|| UNREAD.to_vec());
                if let Some(session) = &sender.session {
                    crate::gateway_health::read_by(w.conn(), &session.id, kernel::now_ms())?;
                }
                let found = store::inbox(w.conn(), &recipient, &states, p.limit.unwrap_or(50))?;
                if p.mark_read {
                    for d in &found {
                        if UNREAD.contains(&d.state) {
                            self.set_state(w, &d.id, DeliveryState::Read)?;
                        }
                    }
                }
                Ok(Inbox {
                    items: Mail::items(w.conn(), found)?,
                    recipient,
                })
            })
        };
        let Some(wait_ms) = p.wait_ms else {
            return read();
        };
        // Held: look again whenever mail changes, until some came.
        let until = Instant::now() + Duration::from_millis(wait_ms.min(MAX_WAIT_MS));
        kernel::blocking(|| {
            loop {
                let seen = crate::wait::rung();
                let now = read()?;
                let left = until.saturating_duration_since(Instant::now());
                if !now.items.is_empty() || left.is_zero() {
                    return Ok(now);
                }
                crate::wait::listen(seen, left.min(crate::wait::LOOK_AGAIN));
            }
        })
    }

    fn items(conn: &Connection, deliveries: Vec<Delivery>) -> Result<Vec<Item>, RpcError> {
        deliveries
            .into_iter()
            .filter_map(|d| match store::get_message(conn, &d.message) {
                Ok(Some(message)) => Some(Ok(Item {
                    delivery: d,
                    message,
                })),
                Ok(None) => None,
                Err(err) => Some(Err(err)),
            })
            .collect()
    }
}

pub(crate) fn register_events(table: &mut MethodTable) {
    table.add_event(event::<Sent>(
        "message.sent",
        "A message was sent, with a delivery for each recipient.",
        "Mail is not in the snapshot: read it with `message.inbox` and `message.thread`.",
    ));
    table.add_event(event::<DeliveryChanged>(
        "delivery.changed",
        "A delivery moved: it arrived, was read, its question was answered, it failed, \
         or it expired unread at its message's deadline.",
        "Replace the delivery whose `id` matches, if you keep it.",
    ));
}

const SEND_DOC: &str = "Send a message to sessions, people or channels.\n\n\
     A recipient whose session ended gets it held until the session returns.\n\n\
     With `expiresAtMs`, a delivery still unread at that time becomes `expired` \
     and the core tells you with a notice in the message's thread. With `key`, \
     sending again under the same key returns the first message instead of \
     making a second: repeat a call that timed out without fear.\n\n\
     Mail waits in the recipient's inbox; whether it also starts a turn of an \
     idle agent is the recipient's choice (`message.wake`). `urgent` asks to \
     wake one that takes only blocking questions: this core's sessions share ten \
     an hour, as do one teammate's device and one gateway's names, and one past \
     that goes as plain mail (`urgentRefused`). A run's agent is \
     addressed `run:<id>` through all its sessions, and someone a gateway \
     speaks for as `ext:<gateway>/<name>` (`gateway.list`); a gateway's session \
     sends with `as` set to the name speaking. Agents that send twenty \
     messages in a row in one thread, with no person's message between, have \
     the next reply refused, and a person is asked to step in.\n\n\
     A teammate's session in a shared project is addressed as `session.list` \
     shows it, `agent:<device>/<session>`, and a teammate in person as \
     `human:<device>`: the message goes sealed through the project's line to \
     their core, which delivers it from `agent:<your device>/<your session>` \
     (or `human:<your device>`) with `who`, your device's name on the team. \
     A teammate's session that ended gets it held on their core until it \
     returns, like one of your own, for seven days at most; mail to a device \
     that left the team is refused. One device sends a shared project at most \
     60 messages a minute and 600 an hour: one over that is `failed`, reason \
     `too fast`.";

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let send = mail.clone();
    table.add(
        method("message.send", SEND_DOC, move |ctx, draft: Draft| {
            send.unless_cut(ctx, draft.reply_to.as_deref())?;
            ctx.kernel.write(|w| {
                let sender = send.sender(w.conn(), ctx.caller)?;
                send.send(w, &sender, &draft)
            })
        })
        .access(Access::Session),
    );
    let reply = mail.clone();
    table.add(
        method(
            "message.reply",
            "Reply to a message: to its sender, in its thread. A reply to a question \
             or a handoff is its answer. Your own unread copy of it is marked read.",
            move |ctx, p: ReplyParams| {
                reply.unless_cut(ctx, Some(&p.message))?;
                ctx.kernel.write(|w| {
                    let sender = reply.sender(w.conn(), ctx.caller)?;
                    let target = store::get_message(w.conn(), &p.message)?.ok_or_else(|| {
                        RpcError::not_found(format!("no message `{}`", p.message))
                    })?;
                    let kind = if matches!(target.kind, Kind::Question | Kind::Handoff) {
                        Kind::Answer
                    } else {
                        Kind::Message
                    };
                    let draft = Draft {
                        to: vec![target.from.clone()],
                        body: p.body,
                        kind: Some(kind),
                        reply_to: Some(target.id.clone()),
                        data: p.data,
                        choice: p.choice,
                        speaking_as: p.speaking_as,
                        ..Draft::default()
                    };
                    let answer = reply.send(w, &sender, &draft)?;
                    // Replying handles it: the replier's own copy is read.
                    crate::read::mark_read(w, &target.id, &sender)?;
                    Ok(answer)
                })
            },
        )
        .access(Access::Session),
    );
    let inbox = mail.clone();
    table.add(
        method(
            "message.inbox",
            "Read an inbox, newest first. With `waitMs` and nothing to return, the call \
             is held until mail comes or the time is up: a program reads its mail in a \
             loop of held calls, with no polling.",
            move |ctx, p: InboxParams| inbox.read_inbox(ctx, &p),
        )
        .access(Access::Session),
    );
    let thread = mail.clone();
    table.add(
        method(
            "message.thread",
            "Read a whole thread, oldest first. Only its participants may.",
            move |ctx, p: ThreadParams| {
                ctx.kernel.read(|c| {
                    let sender = thread.sender(c, ctx.caller)?;
                    let missing = || RpcError::not_found(format!("no message `{}`", p.message));
                    let m = store::get_message(c, &p.message)?.ok_or_else(missing)?;
                    if !sender.is_person() && !sender.participates(c, &m.thread)? {
                        return Err(missing());
                    }
                    Ok(Thread {
                        messages: store::thread_messages(c, &m.thread)?,
                        thread: m.thread,
                    })
                })
            },
        )
        .reads()
        .positional(&["message"])
        .access(Access::Session),
    );
}
