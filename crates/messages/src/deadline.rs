//! Deadlines and keys. A message sent under a key is sent once: a second
//! send under it answers with the first. A message with a deadline expires
//! each delivery still unread when it passes, announces it, and tells the
//! sender with a notice in the message's thread.

use kernel::Write;
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};

use crate::address::{self, Address, SYSTEM};
use crate::mail::{DeliveryChanged, Mail, Sent, new_id};
use crate::store::{self, Delivery, DeliveryState, Kind, Message, Via};

/// Why a delivery on this core expired.
pub const UNREAD: &str = "unread at its deadline";
/// Why a delivery on a teammate's core expired here, on the sending side:
/// this core cannot see their inbox, only that no answer came back.
pub const UNANSWERED: &str =
    "no answer by its deadline; this core cannot see whether a teammate's session read it";

/// Record the key `message` was sent under.
pub(crate) fn set_key(conn: &Connection, message: &str, key: &str) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE messages SET send_key = ?2 WHERE id = ?1",
        (message, key),
    )?;
    Ok(())
}

/// What `sender` sent under `key` before, with its deliveries as they now
/// stand.
pub(crate) fn sent_under(
    conn: &Connection,
    sender: &str,
    key: &str,
) -> Result<Option<Sent>, RpcError> {
    let found: Option<Message> = conn
        .query_row(
            &format!(
                "SELECT {} FROM messages WHERE sender = ?1 AND send_key = ?2",
                store::message_columns()
            ),
            (sender, key),
            store::read_message,
        )
        .optional()?;
    let Some(message) = found else {
        return Ok(None);
    };
    Ok(Some(Sent {
        deliveries: store::deliveries_of(conn, &message.id)?,
        message,
    }))
}

/// The unread deliveries whose message's deadline is at or before `now_ms`,
/// oldest first.
fn due(conn: &Connection, now_ms: i64) -> Result<Vec<String>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT d.id FROM deliveries d JOIN messages m ON m.id = d.message
         WHERE m.expires_at_ms IS NOT NULL AND m.expires_at_ms <= ?1
           AND d.state IN ('held', 'notified') ORDER BY d.n",
    )?;
    let rows = stmt.query_map([now_ms], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What the sender is told when deliveries of `message` expired.
pub fn expired_note(message: &Message, expired: &[Delivery]) -> String {
    let who: Vec<&str> = expired.iter().map(|d| d.recipient.as_str()).collect();
    let why = expired
        .first()
        .and_then(|d| d.reason.as_deref())
        .unwrap_or(UNREAD);
    format!(
        "Your message {} to {} expired: {why}.",
        message.id,
        who.join(", ")
    )
}

impl Mail {
    /// Whether `address` is a session or person of this core, so its inbox
    /// is one this core can see.
    pub(crate) fn is_here(&self, address: &str) -> bool {
        match address::parse(address, "to") {
            Ok(Address::Agent { operator, .. }) => operator == self.operator(),
            Ok(Address::Human { handle }) => handle == self.operator(),
            _ => false,
        }
    }
}

/// Expire every delivery due at `now_ms`, announce each, and tell each
/// message's sender once, when the sender is on this core.
pub(crate) fn expire(mail: &Mail, w: &mut Write<'_>, now_ms: i64) -> Result<(), RpcError> {
    let mut by_message: Vec<(String, Vec<Delivery>)> = Vec::new();
    for id in due(w.conn(), now_ms)? {
        let Some(before) = store::get_delivery(w.conn(), &id)? else {
            continue;
        };
        let reason = if mail.is_here(&before.recipient) {
            UNREAD
        } else {
            UNANSWERED
        };
        w.conn().execute(
            "UPDATE deliveries SET state = 'expired', reason = ?2, updated_at_ms = ?3
             WHERE id = ?1",
            (&id, reason, now_ms),
        )?;
        let Some(delivery) = store::get_delivery(w.conn(), &id)? else {
            continue;
        };
        w.emit(
            "delivery.changed",
            &DeliveryChanged {
                delivery: delivery.clone(),
            },
        )?;
        match by_message.iter_mut().find(|(m, _)| *m == delivery.message) {
            Some((_, list)) => list.push(delivery),
            None => by_message.push((delivery.message.clone(), vec![delivery])),
        }
    }
    for (id, expired) in by_message {
        let Some(message) = store::get_message(w.conn(), &id)? else {
            continue;
        };
        // A teammate's core expires its own copy and tells its own sender.
        if message.from == SYSTEM || message.who.is_some() || !mail.is_here(&message.from) {
            continue;
        }
        tell(w, &message, &expired_note(&message, &expired), now_ms)?;
    }
    Ok(())
}

/// A notice from the core to `about`'s sender, in its thread.
fn tell(w: &mut Write<'_>, about: &Message, body: &str, now_ms: i64) -> Result<(), RpcError> {
    let note = Message {
        id: new_id("m"),
        thread: about.thread.clone(),
        reply_to: Some(about.id.clone()),
        from: SYSTEM.to_owned(),
        to: vec![about.from.clone()],
        kind: Kind::Notice,
        body: body.to_owned(),
        data: Some(serde_json::json!({ "expired": about.id })),
        urgent: false,
        blocking: false,
        choices: None,
        choice: None,
        created_at_ms: now_ms,
        who: None,
        expires_at_ms: None,
    };
    store::insert_message(w.conn(), &note)?;
    let delivery = Delivery {
        id: new_id("d"),
        message: note.id.clone(),
        recipient: about.from.clone(),
        via: Via::Direct,
        state: DeliveryState::Notified,
        updated_at_ms: now_ms,
        reason: None,
    };
    store::insert_delivery(w.conn(), &delivery)?;
    w.emit(
        "message.sent",
        &Sent {
            message: note,
            deliveries: vec![delivery],
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sender_is_told_who_did_not_read_it_and_why() {
        let message: Message = Message {
            id: "m-1".into(),
            thread: "m-1".into(),
            reply_to: None,
            from: "agent:me/s1".into(),
            to: vec![],
            kind: Kind::Message,
            body: String::new(),
            data: None,
            urgent: false,
            blocking: false,
            choices: None,
            choice: None,
            created_at_ms: 0,
            who: None,
            expires_at_ms: Some(5),
        };
        let delivery = |recipient: &str| Delivery {
            id: "d-1".into(),
            message: "m-1".into(),
            recipient: recipient.into(),
            via: Via::Direct,
            state: DeliveryState::Expired,
            updated_at_ms: 5,
            reason: Some(UNREAD.into()),
        };
        assert_eq!(
            expired_note(&message, &[delivery("agent:me/a"), delivery("human:me")]),
            "Your message m-1 to agent:me/a, human:me expired: unread at its deadline."
        );
    }
}
