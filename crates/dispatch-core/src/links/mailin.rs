//! Teammates' messages arriving here: what the shared line carried for
//! this core's device, delivered once into its own mail from the device the
//! line verified, a reply joining only a thread it may, held when its
//! session has ended. What is for an agent here first goes by its person's
//! setting for the team (`team::connection`): denied, asked, or graded.
//! A device that sends too fast is cut off twice over.
//! Each line refuses what one device sends it past the limit, and the
//! sender's core marks that failed. This core also counts what a device
//! sends it across every project they share, and drops what is over: a
//! device on several lines could otherwise send that many times the limit.
//! That second cut cannot reach the sender, whose core sees only its own
//! lines' answers; this core's person is told either way. Also marking a
//! message this core sent failed when a line refuses it. The sending side
//! is `teammail`.

use home::mail::{PER_HOUR, PER_MINUTE, TeamMail, within_limits};
use home::session::key;
use kernel::Write;
use kernel::rpc::RpcError;
use messages::Incoming;
use messages::store::{Kind, word};
use rusqlite::{Connection, OptionalExtension};

use super::teammates::name_of;
use crate::team::connection::{self, store::Ends};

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

    /// Deliver it, when it is for this core's device and from another, on
    /// a sealed line. Each arrives once, however often the line is read,
    /// and a device sending this core too fast across its lines has the
    /// rest dropped. One already past its deadline is not delivered: its
    /// sender's core expires its own copy.
    pub fn deliver(&self, w: &mut Write<'_>) -> Result<(), RpcError> {
        let (mail, from) = (self.mail, self.from);
        if mail.to_device != self.me || from == self.me || home::mail::malformed(mail).is_some() {
            return Ok(());
        }
        let team: Option<String> = w
            .conn()
            .query_row(
                "SELECT team FROM projects WHERE id = ?1",
                [self.project],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(team) = team else {
            return Ok(()); // mail travels only on sealed lines
        };
        let Some((recipient, held)) = self.recipient(w.conn())? else {
            return Ok(());
        };
        let peer = peer_of(from, mail);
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
        if mail.expires_at_ms.is_some_and(|at| at <= kernel::now_ms()) {
            return Ok(());
        }
        // Who may reach an agent here is this core's person's to say, and is
        // decided before the message is anywhere an agent could read it.
        if mail.to_session.is_some() {
            let replies_to = reply_to(w.conn(), from, mail, &recipient)?;
            let ends = Ends {
                team: &team,
                project: self.project,
                device: from,
                peer: &peer,
                here: &recipient,
            };
            if !connection::arrive::admit(w, ends, mail, replies_to.as_deref())? {
                return Ok(());
            }
        }
        hand_over(w, self.project, from, mail, &recipient, held)
    }
}

/// The message here a reply joins: one that crossed between the same two
/// devices and went to or came from `recipient`; otherwise none.
fn reply_to(
    conn: &Connection,
    from: &str,
    mail: &TeamMail,
    recipient: &str,
) -> Result<Option<String>, RpcError> {
    let Some(id) = &mail.reply_to else {
        return Ok(None);
    };
    Ok(conn
        .query_row(
            "SELECT local FROM team_mail WHERE device = ?1 AND here = ?3 AND
               ((inbound = 0 AND local = ?2) OR (inbound = 1 AND remote = ?2 AND local != ''))
             ORDER BY inbound LIMIT 1",
            [from, id, recipient],
            |r| r.get(0),
        )
        .optional()?)
}

/// Put a message the line verified came from device `from` in the inbox of
/// `recipient` here (`held` when its session has ended), and note which it
/// became.
pub(crate) fn hand_over(
    w: &mut Write<'_>,
    project: &str,
    from: &str,
    mail: &TeamMail,
    recipient: &str,
    held: bool,
) -> Result<(), RpcError> {
    let Ok(kind) = word::<Kind>(&mail.kind) else {
        return Ok(());
    };
    let incoming = Incoming {
        from: peer_of(from, mail),
        who: name_of(w.conn(), project, Some(from)),
        recipient: recipient.to_owned(),
        held,
        kind,
        body: mail.body.clone(),
        data: mail.data.clone(),
        urgent: mail.urgent,
        blocking: mail.blocking,
        choices: mail.choices.clone(),
        choice: mail.choice.clone(),
        reply_to: reply_to(w.conn(), from, mail, recipient)?,
        expires_at_ms: mail.expires_at_ms,
    };
    match messages::receive(w, incoming) {
        Ok(sent) => {
            w.conn().execute(
                "UPDATE team_mail SET local = ?1
                 WHERE inbound = 1 AND device = ?2 AND remote = ?3 AND here = ?4",
                (&sent.message.id, from, &mail.id, recipient),
            )?;
            Ok(())
        }
        // A message this core's own checks refuse is dropped, not retried.
        Err(e) if e.kind == kernel::rpc::ErrorKind::InvalidParams => Ok(()),
        Err(e) => Err(e),
    }
}

/// The sender's address: built from the device the line verified.
fn peer_of(from: &str, mail: &TeamMail) -> String {
    match &mail.from_session {
        Some(session) => format!("agent:{from}/{session}"),
        None => format!("human:{from}"),
    }
}

/// A message this core sent that the shared line refused (it came too
/// fast, say): its delivery here is marked failed with `reason`, so the
/// sender sees it never arrived.
pub fn refused(w: &mut Write<'_>, mail: &TeamMail, reason: &str) -> Result<(), RpcError> {
    let to = match &mail.to_session {
        Some(session) => format!("agent:{}/{session}", mail.to_device),
        None => format!("human:{}", mail.to_device),
    };
    messages::fail(w, &mail.id, &to, reason)
}

/// How many messages from `device` were delivered here, across every
/// project, in the minute and the hour before `at_ms`.
fn recent(conn: &Connection, device: &str, at_ms: i64) -> Result<(u32, u32), RpcError> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(at_ms > ?2 - 60000), 0), COUNT(*) FROM team_mail
         WHERE device = ?1 AND inbound = 1 AND dropped = 0 AND at_ms > ?2 - 3600000",
        rusqlite::params![device, at_ms],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A line refused a message from `from` for this core's device because it
/// came too fast (`home::mail`): note it once, and tell the operator. The
/// sender's core marks its own copy failed.
pub fn refused_here(
    w: &mut Write<'_>,
    project: &str,
    operator: &str,
    from: &str,
    id: &str,
    at_ms: i64,
) -> Result<(), RpcError> {
    let noted = w.conn().execute(
        "INSERT OR IGNORE INTO team_mail
             (local, project, device, here, peer, remote, inbound, at_ms, dropped)
         VALUES ('', ?1, ?2, '', '', ?3, 1, ?4, 1)",
        (project, from, id, at_ms),
    )?;
    if noted == 0 {
        return Ok(()); // told of this one before
    }
    too_fast(w, project, operator, from, at_ms)
}

/// A message from `from` came too fast and did not arrive (its row is
/// already noted as dropped): say so in the log, and tell the operator
/// once an hour per device.
fn too_fast(
    w: &mut Write<'_>,
    project: &str,
    operator: &str,
    from: &str,
    at_ms: i64,
) -> Result<(), RpcError> {
    let who = name_of(w.conn(), project, Some(from)).unwrap_or_else(|| from.to_owned());
    eprintln!(
        "team mail: a message from {who} did not arrive: more than {PER_MINUTE} a minute or {PER_HOUR} an hour"
    );
    if told_within_the_hour(w.conn(), from, at_ms)? {
        return Ok(());
    }
    messages::notice(
        w,
        &format!("human:{operator}"),
        &format!(
            "Messages from {who} are arriving faster than {PER_MINUTE} a minute or {PER_HOUR} \
             an hour; the rest do not reach you until they slow down."
        ),
        Some(serde_json::json!({ "teammate": from })),
    )
}

/// Whether a message from `device` refused before the one just noted was
/// refused in the hour before `at_ms`: the operator already heard.
fn told_within_the_hour(conn: &Connection, device: &str, at_ms: i64) -> Result<bool, RpcError> {
    let refused: i64 = conn.query_row(
        "SELECT COUNT(*) FROM team_mail WHERE device = ?1 AND inbound = 1 AND dropped = 1
         AND at_ms > ?2 - 3600000",
        rusqlite::params![device, at_ms],
        |r| r.get(0),
    )?;
    Ok(refused > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_device_delivered_here_is_counted_across_projects() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(super::super::teammail::MIGRATIONS[0].sql)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound, at_ms, dropped)
             VALUES ('a', 'p', 'k-bob', 'h', 'x', 'r1', 1, 1000, 0),
                    ('b', 'p', 'k-bob', 'h', 'x', 'r2', 1, 3000000, 0),
                    ('c', 'q', 'k-bob', 'h', 'x', 'r3', 1, 3590000, 0),
                    ('', 'p', 'k-bob', 'h', 'x', 'r4', 1, 3595000, 1),
                    ('d', 'p', 'k-eve', 'h', 'x', 'r5', 1, 3595000, 0),
                    ('e', 'p', 'k-bob', 'h', 'x', NULL, 0, 3595000, 0);",
        )
        .unwrap();
        assert_eq!(recent(&conn, "k-bob", 3_602_000).unwrap(), (1, 2));
    }

    #[test]
    fn the_operator_hears_of_a_device_refused_for_speed_once_an_hour() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(super::super::teammail::MIGRATIONS[0].sql)
            .unwrap();
        let refuse = |id: &str, at_ms: i64| {
            conn.execute(
                "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound, at_ms, dropped)
                 VALUES ('', 'p', 'k-bob', '', '', ?1, 1, ?2, 1)",
                (id, at_ms),
            )
            .unwrap();
        };
        refuse("r1", 1_000);
        assert!(!told_within_the_hour(&conn, "k-bob", 1_000).unwrap());
        refuse("r2", 2_000);
        assert!(told_within_the_hour(&conn, "k-bob", 2_000).unwrap());
        refuse("r3", 3_700_000);
        assert!(
            !told_within_the_hour(&conn, "k-bob", 3_700_000).unwrap(),
            "an hour on, they hear again"
        );
        assert!(!told_within_the_hour(&conn, "k-eve", 2_000).unwrap());
    }
}
