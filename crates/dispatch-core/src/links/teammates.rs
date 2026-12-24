//! Teammates' sessions as this core shows them: listed beside its own by
//! `session.list` and the `events.subscribe` snapshot, and sent to
//! subscribers as `session.teammate` whenever a shared board changes one.
//! A record this core published itself is never a teammate's.

use std::collections::BTreeSet;

use home::session::{KEEP_ENDED_MS, Seen};
use kernel::Write;
use kernel::rpc::RpcError;
use rusqlite::Connection;
use serde_json::Value;
use sessions::TeammateEvent;
use sessions::store::{Kind, Observed, Session, State};

use super::team::Shared;
use crate::methods::machine::machine_id;

/// Whether this core published `seen`: on a sealed line, by its device; on
/// a line no device signs, by its machine.
fn mine(seen: &Seen, machine: &str, device: Option<&str>) -> bool {
    match &seen.device {
        Some(d) => Some(d.as_str()) == device,
        None => seen.record.machine == machine,
    }
}

/// Whether a teammate's record is still shown: a session (a core's
/// announcement never is), not ended or ended less than a day ago by the
/// line's clock.
fn kept(seen: &Seen, now: i64) -> bool {
    !seen.record.is_core() && (seen.record.ended_ms.is_none() || now - seen.at_ms < KEEP_ENDED_MS)
}

impl sessions::Teammates for Shared {
    fn sessions(&self, conn: &Connection) -> Result<Vec<Session>, RpcError> {
        let me = machine_id(conn)?;
        let my_device = self.links.secrets().device()?.id();
        let now = kernel::now_ms();
        // A copy kept from a team this device left still holds the sessions
        // teammates published on it: they are nobody here any more.
        let shared: BTreeSet<String> = conn
            .prepare("SELECT id FROM projects WHERE team IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(self
            .published(conn)?
            .into_iter()
            .filter(|(_, (seen, _))| !mine(seen, &me, Some(&my_device)) && kept(seen, now))
            .filter(|(_, (seen, project))| seen.device.is_none() || shared.contains(project))
            .map(|(key, (seen, project))| {
                let who = name_of(conn, &project, seen.device.as_deref());
                teammate(key, seen, who)
            })
            .collect())
    }
}

/// Tell subscribers a shared board changed the record under `key`: the
/// session as `session.list` now shows it, or none once it is not shown.
/// `seen` is the board's record after the change; `device` is this core's.
pub fn emit(
    w: &mut Write<'_>,
    project: &str,
    key: &str,
    seen: Option<&Seen>,
    device: Option<&str>,
) -> Result<u64, RpcError> {
    let machine = machine_id(w.conn())?;
    if seen.is_some_and(|s| mine(s, &machine, device) || s.record.is_core())
        || key.ends_with(&format!("/{}", home::session::CORE))
    {
        return Ok(0);
    }
    let session = seen.filter(|s| kept(s, kernel::now_ms())).map(|s| {
        let who = name_of(w.conn(), project, s.device.as_deref());
        teammate(key.to_owned(), s.clone(), who)
    });
    w.emit(
        "session.teammate",
        &TeammateEvent {
            id: key.to_owned(),
            session,
        },
    )
}

/// The name `device` has on the signed list of the team that shares
/// `project`, as this core last verified it, or none; see
/// `team::members::name_on`.
pub(crate) fn name_of(conn: &Connection, project: &str, device: Option<&str>) -> Option<String> {
    use rusqlite::OptionalExtension as _;
    let device = device?;
    let team: String = conn
        .query_row("SELECT team FROM projects WHERE id = ?1", [project], |r| {
            r.get(0)
        })
        .optional()
        .ok()
        .flatten()?;
    crate::team::members::name_on(conn, &team, device)
}

/// A teammate's published session as this core lists it, named by its
/// device's place on the team's list when that is known.
fn teammate(key: String, seen: Seen, who: Option<String>) -> Session {
    let r = seen.record;
    // Their core's own words about what the session is for: cleaned and
    // capped before anything here shows them.
    let (purpose, tags) = sessions::purpose::shown(r.purpose.as_deref(), &r.tags);
    let word = |w: &str| serde_json::from_value::<State>(Value::from(w)).ok();
    let state = if r.ended_ms.is_some() {
        Some(State::Ended)
    } else {
        r.state.as_deref().and_then(word)
    };
    let observed = match state {
        Some(State::Ended) => Some(Observed::Ended),
        Some(State::Stalled) => Some(Observed::Stalled),
        _ => None,
    };
    Session {
        address: format!("agent:{key}"),
        id: key,
        kind: if r.kind == "agent" {
            Kind::Agent
        } else {
            Kind::Terminal
        },
        client: r.client,
        label: r.label,
        terminal: None,
        cwd: None,
        state,
        status: None,
        observed,
        started_at_ms: r.started_ms,
        ended_at_ms: r.ended_ms,
        waiting_on: None,
        machine: Some(r.machine),
        device: seen.device,
        who,
        task: r.task,
        run: r.run,
        purpose,
        tags,
    }
}

#[cfg(test)]
mod tests {
    use home::session::SessionRecord;

    use super::*;

    #[test]
    fn a_name_comes_from_the_projects_own_team_and_a_shared_name_is_told_apart() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (id TEXT, team TEXT);
             CREATE TABLE team_device_names (team TEXT, device TEXT, name TEXT);
             INSERT INTO projects VALUES ('p-work', 'tm-a'), ('p-side', 'tm-b');
             INSERT INTO team_device_names VALUES
               ('tm-a', 'k-ada', 'ada'), ('tm-b', 'k-ada', 'boss'),
               ('tm-a', 'k-bob', 'bob'), ('tm-a', 'k-eve1', 'B.ob');",
        )
        .unwrap();
        assert_eq!(
            name_of(&conn, "p-work", Some("k-ada")).as_deref(),
            Some("ada")
        );
        assert_eq!(
            name_of(&conn, "p-side", Some("k-ada")).as_deref(),
            Some("boss")
        );
        let bob = name_of(&conn, "p-work", Some("k-bob")).unwrap();
        let eve = name_of(&conn, "p-work", Some("k-eve1")).unwrap();
        assert!(
            bob.starts_with("bob (") && eve.starts_with("B.ob ("),
            "{bob} / {eve}"
        );
        assert_ne!(bob, eve, "a name another device shares is told apart");
        assert_eq!(
            name_of(&conn, "p-side", Some("k-bob")),
            None,
            "not on that team"
        );
        assert_eq!(name_of(&conn, "p-work", None), None);
    }

    fn seen(machine: &str, device: Option<&str>, ended: Option<i64>, at_ms: i64) -> Seen {
        Seen {
            record: SessionRecord {
                machine: machine.into(),
                session: "s1".into(),
                kind: "agent".into(),
                client: None,
                label: None,
                state: Some("working".into()),
                task: None,
                run: None,
                started_ms: 1,
                ended_ms: ended,
                rules: None,
                purpose: None,
                tags: Vec::new(),
            },
            device: device.map(str::to_owned),
            seq: 1,
            at_ms,
        }
    }

    #[test]
    fn a_record_is_mine_by_device_on_a_sealed_line_and_by_machine_on_a_plain_one() {
        assert!(mine(&seen("m-a", Some("d-a"), None, 0), "m-b", Some("d-a")));
        // Claiming this machine under another device does not make it mine.
        assert!(!mine(
            &seen("m-a", Some("d-b"), None, 0),
            "m-a",
            Some("d-a")
        ));
        assert!(mine(&seen("m-a", None, None, 0), "m-a", Some("d-a")));
        assert!(!mine(&seen("m-b", None, None, 0), "m-a", None));
    }

    #[test]
    fn an_ended_record_is_kept_for_a_day() {
        assert!(kept(&seen("m", None, None, 0), KEEP_ENDED_MS * 3));
        assert!(kept(&seen("m", None, Some(5), 10), 10 + KEEP_ENDED_MS - 1));
        assert!(!kept(&seen("m", None, Some(5), 10), 10 + KEEP_ENDED_MS));
    }
}
