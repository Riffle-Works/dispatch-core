//! Teammates' messages arriving here: what the shared line carried for
//! this core's device, delivered once into its own mail from the device the
//! line verified, a reply joining only a thread it may, and a device that
//! sends too fast cut off. Also marking a message this core sent failed
//! when the line refuses it. The sending side is `teammail`.

use home::mail::TeamMail;
use home::session::key;
use kernel::Write;
use kernel::rpc::RpcError;
use messages::Incoming;
use messages::store::{Kind, word};
use rusqlite::{Connection, OptionalExtension};

use super::teammates::name_of;

/// A teammate's message the line carried, as this core applies it: the
/// project and its board after the entry, this core's device and operator,
/// the device the line verified it came from, and the line's time.
pub struct Arrival<'a> {
    pub project: &'a str,
    pub board: &'a home::Board,
    pub me: &'a str,
    pub operator: &'a str,
    pub from: &'a str,
    pub mail: &'a TeamMail,
    pub at_ms: i64,
}

impl Arrival<'_> {
    /// Who here it is for, and whether that session has ended; none when
    /// it is not for this core. A message for a session goes only to one of
    /// this core's own that it published to that board, or that sent mail
    /// to `from` before; one for the person goes to the operator.
    fn recipient(&self, conn: &Connection) -> Result<Option<(String, bool)>, RpcError> {
        let Some(session) = &self.mail.to_session else {
            return Ok(Some((format!("human:{}", self.operator), false)));
        };
        let reader = sessions::store::Reader {
            operator: self.operator.to_owned(),
        };
        let Some(s) = reader.get(conn, session)? else {
            return Ok(None);
        };
        let published = self
            .board
            .sessions
            .get(&key(self.me, session))
            .is_some_and(|seen| seen.device.as_deref() == Some(self.me));
        let wrote_to_them = conn
            .query_row(
                "SELECT 1 FROM team_mail WHERE here = ?1 AND device = ?2 AND inbound = 0",
                [&s.address, self.from],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !published && !wrote_to_them {
            return Ok(None);
        }
        let ended = s.observed == Some(sessions::store::Observed::Ended);
        Ok(Some((s.address, ended)))
    }

    /// The message here a reply joins: one that crossed between the same
    /// two devices and went to or came from `recipient`; otherwise none.
    fn reply_to(&self, conn: &Connection, recipient: &str) -> Result<Option<String>, RpcError> {
        let Some(id) = &self.mail.reply_to else {
            return Ok(None);
        };
        Ok(conn
            .query_row(
                "SELECT local FROM team_mail WHERE device = ?1 AND here = ?3 AND
                   ((inbound = 0 AND local = ?2) OR (inbound = 1 AND remote = ?2 AND local != ''))
                 ORDER BY inbound LIMIT 1",
                [self.from, id, recipient],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Deliver it, when it is for this core's device and from another, on
    /// a sealed line. Each arrives once, however often the line is read,
    /// and a device sending too fast has the rest dropped.
    pub fn deliver(&self, w: &mut Write<'_>) -> Result<(), RpcError> {
        let (mail, from) = (self.mail, self.from);
        if mail.to_device != self.me || from == self.me || home::mail::malformed(mail).is_some() {
            return Ok(());
        }
        let sealed: Option<String> = w
            .conn()
            .query_row(
                "SELECT team FROM projects WHERE id = ?1",
                [self.project],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if sealed.is_none() {
            return Ok(()); // mail travels only on sealed lines
        }
        let Some((recipient, held)) = self.recipient(w.conn())? else {
            return Ok(());
        };
        let peer = match &mail.from_session {
            Some(session) => format!("agent:{from}/{session}"),
            None => format!("human:{from}"),
        };
        let seen_before = w
            .conn()
            .query_row(
                "SELECT 1 FROM team_mail WHERE inbound = 1 AND device = ?1 AND remote = ?2 AND here = ?3",
                [from, &mail.id, &recipient],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if seen_before {
            return Ok(()); // delivered (or dropped) before
        }
        let (minute, hour) = recent(w.conn(), from, self.at_ms)?;
        let dropped = !within_limits(minute, hour);
        w.conn().execute(
            "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound, at_ms, dropped)
             VALUES ('', ?1, ?2, ?3, ?4, ?5, 1, ?6, ?7)",
            (self.project, from, &recipient, &peer, &mail.id, self.at_ms, dropped),
        )?;
        if dropped {
            return too_fast(w, self.project, self.operator, from, self.at_ms);
        }
        let Ok(kind) = word::<Kind>(&mail.kind) else {
            return Ok(());
        };
        let incoming = Incoming {
            from: peer,
            who: name_of(w.conn(), self.project, Some(from)),
            recipient: recipient.clone(),
            held,
            kind,
            body: mail.body.clone(),
            data: mail.data.clone(),
            urgent: mail.urgent,
            blocking: mail.blocking,
            choices: mail.choices.clone(),
            choice: mail.choice.clone(),
            reply_to: self.reply_to(w.conn(), &recipient)?,
        };
        match messages::receive(w, incoming) {
            Ok(sent) => {
                w.conn().execute(
                    "UPDATE team_mail SET local = ?1
                     WHERE inbound = 1 AND device = ?2 AND remote = ?3 AND here = ?4",
                    (&sent.message.id, from, &mail.id, &recipient),
                )?;
                Ok(())
            }
            // A message this core's own checks refuse is dropped, not retried.
            Err(e) if e.kind == kernel::rpc::ErrorKind::InvalidParams => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// A message this core sent that the shared line refused (the session
/// ended before it got there, say): its delivery here is marked failed
/// with `reason`, so the sender sees it never arrived.
pub fn refused(w: &mut Write<'_>, mail: &TeamMail, reason: &str) -> Result<(), RpcError> {
    let to = match &mail.to_session {
        Some(session) => format!("agent:{}/{session}", mail.to_device),
        None => format!("human:{}", mail.to_device),
    };
    messages::fail(w, &mail.id, &to, reason)
}

/// The most messages one device's core delivers here in a minute, and in
/// an hour, by the line's clock; the rest are dropped.
pub const PER_MINUTE: u32 = 60;
pub const PER_HOUR: u32 = 600;

/// Whether one more message fits after `minute` and `hour` delivered.
fn within_limits(minute: u32, hour: u32) -> bool {
    minute < PER_MINUTE && hour < PER_HOUR
}

/// How many messages from `device` were delivered in the minute and the
/// hour before `at_ms`.
fn recent(conn: &Connection, device: &str, at_ms: i64) -> Result<(u32, u32), RpcError> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(at_ms > ?2 - 60000), 0), COUNT(*) FROM team_mail
         WHERE device = ?1 AND inbound = 1 AND dropped = 0 AND at_ms > ?2 - 3600000",
        rusqlite::params![device, at_ms],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A message from `from` came too fast and was dropped: say so in the log,
/// and tell the operator once an hour per device.
fn too_fast(
    w: &mut Write<'_>,
    project: &str,
    operator: &str,
    from: &str,
    at_ms: i64,
) -> Result<(), RpcError> {
    let who = name_of(w.conn(), project, Some(from)).unwrap_or_else(|| from.to_owned());
    eprintln!(
        "team mail: dropped a message from {who}: more than {PER_MINUTE} a minute or {PER_HOUR} an hour"
    );
    let earlier: i64 = w.conn().query_row(
        "SELECT COUNT(*) FROM team_mail WHERE device = ?1 AND inbound = 1 AND dropped = 1
         AND at_ms > ?2 - 3600000",
        rusqlite::params![from, at_ms],
        |r| r.get(0),
    )?;
    if earlier > 1 {
        return Ok(());
    }
    messages::notice(
        w,
        &format!("human:{operator}"),
        &format!(
            "Messages from {who} are arriving faster than {PER_MINUTE} a minute or {PER_HOUR} \
             an hour; the rest are dropped until they slow down."
        ),
        Some(serde_json::json!({ "teammate": from })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_gets_sixty_a_minute_and_six_hundred_an_hour() {
        assert!(within_limits(0, 0));
        assert!(within_limits(PER_MINUTE - 1, PER_HOUR - 1));
        assert!(!within_limits(PER_MINUTE, 100));
        assert!(!within_limits(10, PER_HOUR));
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(super::super::teammail::MIGRATIONS[0].sql)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound, at_ms, dropped)
             VALUES ('a', 'p', 'k-bob', 'h', 'x', 'r1', 1, 1000, 0),
                    ('b', 'p', 'k-bob', 'h', 'x', 'r2', 1, 3000000, 0),
                    ('c', 'p', 'k-bob', 'h', 'x', 'r3', 1, 3590000, 0),
                    ('', 'p', 'k-bob', 'h', 'x', 'r4', 1, 3595000, 1),
                    ('d', 'p', 'k-eve', 'h', 'x', 'r5', 1, 3595000, 0),
                    ('e', 'p', 'k-bob', 'h', 'x', NULL, 0, 3595000, 0);",
        )
        .unwrap();
        assert_eq!(recent(&conn, "k-bob", 3_602_000).unwrap(), (1, 2));
    }
}
