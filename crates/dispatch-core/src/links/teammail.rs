//! Messages between teammates' sessions on different cores.
//!
//! A teammate's session is addressed as `session.list` shows it,
//! `agent:<device>/<session>`, and a teammate in person as `human:<device>`.
//! Sending puts a `Mail` command on the line of a sealed project both share;
//! the core that opens it stamps the device it came from. Each core applies
//! it, and only the addressed device's core delivers it, into its own mail,
//! from an address it builds from that stamped device; mail for a session
//! of theirs that has ended is held there until it returns. A reply goes back the
//! same way. `team_mail` remembers which messages crossed, so a reply can
//! only join a thread a message between the same two devices started.

use std::sync::Arc;

use home::Command;
use home::mail::{MAIL_RULES, TeamMail, word_ok};
use home::session::{Seen, key};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use link::Queued;
use messages::Sender;
use messages::store::{DeliveryState, Kind, Message, text};
use rusqlite::{Connection, OptionalExtension};

use super::{Links, outbox};
use crate::homes::Homes;
use crate::methods::task::board::cid_or_new;
use crate::team::members::{is_member, members_of, name_on};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        // Each message that crossed to or from a teammate's core: its id here,
        // the other device, the address here (sender out, recipient in), the
        // other side's address, and, coming in, its id on the sending core, when
        // the line carried it, and whether it was dropped for coming too fast.
        id: "link/0003-team-mail",
        sql: "CREATE TABLE team_mail (
              local TEXT NOT NULL,
              project TEXT NOT NULL,
              device TEXT NOT NULL,
              here TEXT NOT NULL,
              peer TEXT NOT NULL,
              remote TEXT,
              inbound INTEGER NOT NULL,
              at_ms INTEGER NOT NULL DEFAULT 0,
              dropped INTEGER NOT NULL DEFAULT 0
          );
          CREATE INDEX team_mail_from ON team_mail (device, inbound, at_ms);
          CREATE UNIQUE INDEX team_mail_once ON team_mail (device, remote, here)
              WHERE inbound = 1;
          CREATE INDEX team_mail_local ON team_mail (local);
          CREATE INDEX team_mail_peer ON team_mail (peer, inbound);",
    },
    Migration {
        // Mail the line delivered before messages recorded where they were
        // written is a teammate's, named or not: mark it, so it is fenced.
        id: "link/0004-mail-origin",
        sql: "UPDATE messages SET origin = 'team' WHERE origin IS NULL AND id IN
              (SELECT local FROM team_mail WHERE inbound = 1 AND local != '');",
    },
];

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
                && !seen.record.is_core()
                && found
                    .as_ref()
                    .is_none_or(|(.., held)| held.at_ms < seen.at_ms)
            {
                found = Some((project, team, seen));
            }
        }
        Ok(found)
    }

    /// A device on `team` (other than `me`) whose core has not shown it
    /// reads team mail as these rules send it: every core on a shared line
    /// applies every entry, and one with older rules would stop there. A
    /// core shows it by the rules version on the session records it
    /// publishes (its announcement, when it runs no session).
    fn behind(&self, conn: &Connection, team: &str, me: &str) -> Result<Option<String>, RpcError> {
        let mut known: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for (project, t) in sealed_projects(conn)? {
            if t != team {
                continue;
            }
            self.homes.with(&project, |log| {
                for seen in log.state().sessions.values() {
                    if let (Some(device), Some(rules)) = (&seen.device, seen.record.rules) {
                        let held = known.entry(device.clone()).or_default();
                        *held = (*held).max(rules);
                    }
                }
                Ok(())
            })?;
        }
        Ok(members_of(conn, team)?
            .into_iter()
            .find(|device| *device != me && known.get(device).is_none_or(|r| *r < MAIL_RULES)))
    }

    /// Where `address` leads, if it is a teammate's, and whether its
    /// session has ended (their core holds mail for it). A session is reached
    /// through the project whose board holds it, or one that sent mail here
    /// through the project it came by; a person through the project their
    /// mail came by, or the first sealed project of a team they are on.
    fn route(&self, conn: &Connection, address: &str) -> Result<Option<(Route, bool)>, RpcError> {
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
        let mut ended = false;
        if let Some(session) = session
            && let Some((project, team, seen)) = self.published(conn, device, session)?
        {
            ended = seen.record.ended_ms.is_some();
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
        if let Some(behind) = self.behind(conn, &team, &me)? {
            let who = name_on(conn, &team, &behind).unwrap_or(behind);
            return Err(RpcError::conflict(format!(
                "{who} needs to update Dispatch to get messages"
            ))
            .hint(
                "Every device on the team reads a shared project's line; mail waits until all can.",
            ));
        }
        let route = Route {
            project,
            device: device.to_owned(),
            session: session.map(str::to_owned),
        };
        Ok(Some((route, ended)))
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
    fn recipient(
        &self,
        conn: &Connection,
        address: &str,
    ) -> Result<Option<DeliveryState>, RpcError> {
        Ok(self.route(conn, address)?.map(|(_, ended)| {
            if ended {
                DeliveryState::Held
            } else {
                DeliveryState::Notified
            }
        }))
    }

    fn send(
        &self,
        conn: &Connection,
        sender: &Sender,
        message: &Message,
        to: &str,
    ) -> Result<(), RpcError> {
        let (route, _) = self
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
            expires_at_ms: message.expires_at_ms,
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
            "INSERT INTO team_mail (local, project, device, here, peer, remote, inbound) VALUES ('m-in', 'p', 'k-bob', 'agent:me/s1', 'agent:k-bob/s9', 'm-theirs', 1);
             INSERT INTO team_mail (local, project, device, here, peer, remote, inbound) VALUES ('m-out', 'p', 'k-bob', 'agent:me/s1', 'agent:k-bob/s9', NULL, 0);",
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
