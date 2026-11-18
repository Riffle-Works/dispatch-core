//! Messages between teammates' sessions on different cores.
//!
//! A teammate's session is addressed as `session.list` shows it,
//! `agent:<device>/<session>`, and a teammate in person as `human:<device>`.
//! Sending puts a `Mail` command on the line of a sealed project both share;
//! the core that opens it stamps the device it came from. Each core applies
//! it, and only the addressed device's core delivers it, into its own mail,
//! from an address it builds from that stamped device. A reply goes back the
//! same way. `team_mail` remembers which messages crossed, so a reply can
//! only join a thread a message between the same two devices started.

use std::sync::Arc;

use home::Command;
use home::mail::{TeamMail, word_ok};
use home::session::{Seen, key};
use kernel::Write;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use link::Queued;
use messages::store::{Kind, Message, text, word};
use messages::{Incoming, Sender};
use rusqlite::{Connection, OptionalExtension};

use super::teammates::name_of;
use super::{Links, outbox};
use crate::homes::Homes;
use crate::methods::task::board::cid_or_new;
use crate::team::members::{is_member, name_on};

pub const MIGRATIONS: &[Migration] = &[Migration {
    // Each message that crossed to or from a teammate's core: its id here,
    // the other device, the address here (sender out, recipient in), the
    // other side's address, and, coming in, its id on the sending core.
    id: "link/0003-team-mail",
    sql: "CREATE TABLE team_mail (
              local TEXT NOT NULL,
              project TEXT NOT NULL,
              device TEXT NOT NULL,
              here TEXT NOT NULL,
              peer TEXT NOT NULL,
              remote TEXT,
              inbound INTEGER NOT NULL
          );
          CREATE UNIQUE INDEX team_mail_once ON team_mail (device, remote, here)
              WHERE inbound = 1;
          CREATE INDEX team_mail_local ON team_mail (local);
          CREATE INDEX team_mail_peer ON team_mail (peer, inbound);",
}];

/// Where a teammate's address leads: the shared project to send through,
/// the device and the session on it (none for its person).
#[derive(Debug, Clone, PartialEq)]
struct Route {
    project: String,
    device: String,
    session: Option<String>,
}

/// The device and session an address names, if it has a teammate's form.
fn parts(address: &str) -> Option<(&str, Option<&str>)> {
    let (device, session) = if let Some(key) = address.strip_prefix("agent:") {
        let (device, session) = key.split_once('/')?;
        (device, Some(session))
    } else {
        (address.strip_prefix("human:")?, None)
    };
    (word_ok(device) && session.is_none_or(word_ok)).then_some((device, session))
}

/// The sealed projects here, with their team.
fn sealed_projects(conn: &Connection) -> Result<Vec<(String, String)>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT id, team FROM projects WHERE team IS NOT NULL ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The project mail from `peer` last came through, if any did.
fn came_through(conn: &Connection, peer: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT project FROM team_mail WHERE peer = ?1 AND inbound = 1
             ORDER BY rowid DESC LIMIT 1",
            [peer],
            |r| r.get(0),
        )
        .optional()?)
}

/// The messages to teammates' cores: an implementation of
/// `messages::Remote` over this core's shared projects.
#[derive(Debug)]
pub struct TeamPost {
    pub homes: Arc<Homes>,
    pub links: Arc<Links>,
}

impl TeamPost {
    /// The board record of a teammate's session, newest first across the
    /// sealed projects, with the project and team that hold it.
    fn published(
        &self,
        conn: &Connection,
        device: &str,
        session: &str,
    ) -> Result<Option<(String, String, Seen)>, RpcError> {
        let key = key(device, session);
        let mut found: Option<(String, String, Seen)> = None;
        for (project, team) in sealed_projects(conn)? {
            let seen = self
                .homes
                .with(&project, |log| Ok(log.state().sessions.get(&key).cloned()))?;
            if let Some(seen) = seen
                && seen.device.as_deref() == Some(device)
                && found
                    .as_ref()
                    .is_none_or(|(.., held)| held.at_ms < seen.at_ms)
            {
                found = Some((project, team, seen));
            }
        }
        Ok(found)
    }

    /// Where `address` leads, if it is a teammate's. A session is reached
    /// through the project whose board holds it, or one that sent mail here
    /// through the project it came by; a person through the project their
    /// mail came by, or the first sealed project of a team they are on.
    fn route(&self, conn: &Connection, address: &str) -> Result<Option<Route>, RpcError> {
        let Some((device, session)) = parts(address) else {
            return Ok(None);
        };
        let me = self.links.secrets().device()?.id();
        let sealed = sealed_projects(conn)?;
        let team_of = |project: &str| {
            sealed
                .iter()
                .find(|(p, _)| p == project)
                .map(|(_, t)| t.clone())
        };
        let mut place: Option<(String, String)> = None;
        if let Some(session) = session
            && let Some((project, team, seen)) = self.published(conn, device, session)?
        {
            if seen.record.ended_ms.is_some() {
                return Err(RpcError::conflict(format!(
                    "`{address}` has ended: mail goes only to a teammate's live session"
                )));
            }
            place = Some((project, team));
        }
        if place.is_none()
            && let Some(project) = came_through(conn, address)?
        {
            place = team_of(&project).map(|team| (project, team));
        }
        if place.is_none() && session.is_none() {
            for (project, team) in &sealed {
                if is_member(conn, team, device)? {
                    place = Some((project.clone(), team.clone()));
                    break;
                }
            }
        }
        let Some((project, team)) = place else {
            return Ok(None);
        };
        if device == me {
            return Err(RpcError::invalid_params(format!(
                "`{address}` is on this core: address its sessions as agent:<operator>/<id>"
            )));
        }
        if !is_member(conn, &team, device)? {
            let who = name_on(conn, &team, device).unwrap_or_else(|| device.to_owned());
            return Err(RpcError::conflict(format!(
                "{who}'s device is no longer on team `{team}`: mail to it is refused"
            )));
        }
        Ok(Some(Route {
            project,
            device: device.to_owned(),
            session: session.map(str::to_owned),
        }))
    }
}

/// The id a reply names for the message it replies to, as `device` knows
/// it: the sender's own id for one that came from there, this core's id for
/// one that went there. A message that never crossed between the two is
/// not named.
fn reply_id(conn: &Connection, local: &str, device: &str) -> Result<Option<String>, RpcError> {
    let found: Option<(Option<String>, bool)> = conn
        .query_row(
            "SELECT remote, inbound FROM team_mail WHERE local = ?1 AND device = ?2
             ORDER BY inbound DESC LIMIT 1",
            [local, device],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match found {
        Some((remote, true)) => remote,
        Some((_, false)) => Some(local.to_owned()),
        None => None,
    })
}

impl messages::Remote for TeamPost {
    fn recipient(&self, conn: &Connection, address: &str) -> Result<Option<String>, RpcError> {
        Ok(self.route(conn, address)?.map(|_| address.to_owned()))
    }

    fn send(
        &self,
        conn: &Connection,
        sender: &Sender,
        message: &Message,
        to: &str,
    ) -> Result<(), RpcError> {
        let route = self
            .route(conn, to)?
            .ok_or_else(|| RpcError::not_found(format!("`{to}` is no teammate's")))?;
        if message.kind == Kind::Notice {
            return Err(RpcError::invalid_params(
                "kind: a notice does not go to a teammate",
            ));
        }
        let reply_to = match &message.reply_to {
            Some(local) => reply_id(conn, local, &route.device)?,
            None => None,
        };
        let mail = TeamMail {
            id: message.id.clone(),
            to_device: route.device.clone(),
            to_session: route.session.clone(),
            from_session: sender.session.as_ref().map(|s| s.id.clone()),
            kind: text(&message.kind),
            body: message.body.clone(),
            data: message.data.clone(),
            urgent: message.urgent,
            blocking: message.blocking,
            choices: message.choices.clone(),
            choice: message.choice.clone(),
            reply_to,
        };
        if let Some(why) = home::mail::malformed(&mail) {
            return Err(RpcError::invalid_params(why));
        }
        let queued = Queued {
            cid: cid_or_new(None),
            actor: sender.address.clone(),
            at_ms: kernel::now_ms(),
            command: Command::Mail { device: None, mail },
        };
        outbox::queue(conn, &route.project, &queued)?;
        conn.execute(
            "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, 0)",
            (
                &message.id,
                &route.project,
                &route.device,
                &sender.address,
                to,
            ),
        )?;
        let machine: Option<String> = conn.query_row(
            "SELECT home_machine FROM projects WHERE id = ?1",
            [&route.project],
            |r| r.get(0),
        )?;
        if let Some(machine) = machine {
            self.links.poke(&machine);
        }
        Ok(())
    }
}

/// Deliver a teammate's message the line carried, when it is for this
/// core's device: `from` is the device the line verified it came from, and
/// `board` the project's board after it. A message for a session goes only
/// to one of this core's own that it published to that board, or that
/// sent mail to `from` before; one for the person goes to the operator.
/// Each arrives once, however often the line is read. A reply joins the
/// thread it names only when that message crossed between the same two
/// devices and went to or came from the very recipient here; otherwise it
/// starts its own.
pub fn deliver(
    w: &mut Write<'_>,
    project: &str,
    board: &home::Board,
    me: &str,
    operator: &str,
    from: &str,
    mail: &TeamMail,
) -> Result<(), RpcError> {
    if mail.to_device != me || from == me || home::mail::malformed(mail).is_some() {
        return Ok(());
    }
    let team: Option<String> = w
        .conn()
        .query_row("SELECT team FROM projects WHERE id = ?1", [project], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    if team.is_none() {
        return Ok(()); // mail travels only on sealed lines
    }
    let peer = match &mail.from_session {
        Some(session) => format!("agent:{from}/{session}"),
        None => format!("human:{from}"),
    };
    let (recipient, held) = match &mail.to_session {
        None => (format!("human:{operator}"), false),
        Some(session) => {
            let reader = sessions::store::Reader {
                operator: operator.to_owned(),
            };
            let Some(s) = reader.get(w.conn(), session)? else {
                return Ok(());
            };
            let published = board
                .sessions
                .get(&key(me, session))
                .is_some_and(|seen| seen.device.as_deref() == Some(me));
            let wrote_to_them: bool = w
                .conn()
                .query_row(
                    "SELECT 1 FROM team_mail WHERE here = ?1 AND device = ?2 AND inbound = 0",
                    [&s.address, from],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if !published && !wrote_to_them {
                return Ok(());
            }
            let ended = s.observed == Some(sessions::store::Observed::Ended);
            (s.address, ended)
        }
    };
    let fresh = w.conn().execute(
        "INSERT OR IGNORE INTO team_mail (local, project, device, here, peer, remote, inbound)
         VALUES ('', ?1, ?2, ?3, ?4, ?5, 1)",
        (project, from, &recipient, &peer, &mail.id),
    )?;
    if fresh == 0 {
        return Ok(()); // delivered before
    }
    let reply_to = match &mail.reply_to {
        Some(id) => w
            .conn()
            .query_row(
                "SELECT local FROM team_mail WHERE device = ?1 AND here = ?3 AND
                   ((inbound = 0 AND local = ?2) OR (inbound = 1 AND remote = ?2 AND local != ''))
                 ORDER BY inbound LIMIT 1",
                [from, id, &recipient],
                |r| r.get(0),
            )
            .optional()?,
        None => None,
    };
    let Ok(kind) = word::<Kind>(&mail.kind) else {
        return Ok(());
    };
    let incoming = Incoming {
        from: peer,
        who: name_of(w.conn(), project, Some(from)),
        recipient: recipient.clone(),
        held,
        kind,
        body: mail.body.clone(),
        data: mail.data.clone(),
        urgent: mail.urgent,
        blocking: mail.blocking,
        choices: mail.choices.clone(),
        choice: mail.choice.clone(),
        reply_to,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_teammates_address_names_a_device_and_maybe_a_session() {
        assert_eq!(parts("agent:Ab-c_9/t1"), Some(("Ab-c_9", Some("t1"))));
        assert_eq!(parts("human:Ab-c_9"), Some(("Ab-c_9", None)));
        for bad in [
            "agent:x",
            "agent:a/b/c",
            "human:a b",
            "channel:x",
            "agent:/t1",
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_reply_names_only_a_message_that_crossed_between_the_two_devices() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn.execute_batch(
            "INSERT INTO team_mail VALUES ('m-in', 'p', 'k-bob', 'agent:me/s1', 'agent:k-bob/s9', 'm-theirs', 1);
             INSERT INTO team_mail VALUES ('m-out', 'p', 'k-bob', 'agent:me/s1', 'agent:k-bob/s9', NULL, 0);",
        )
        .unwrap();
        assert_eq!(
            reply_id(&conn, "m-in", "k-bob").unwrap().as_deref(),
            Some("m-theirs")
        );
        assert_eq!(
            reply_id(&conn, "m-out", "k-bob").unwrap().as_deref(),
            Some("m-out")
        );
        assert_eq!(
            reply_id(&conn, "m-in", "k-eve").unwrap(),
            None,
            "another device"
        );
        assert_eq!(reply_id(&conn, "m-local", "k-bob").unwrap(), None);
    }
}
