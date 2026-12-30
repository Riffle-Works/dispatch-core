//! `team.members`: the teams this device belongs to and who is on each,
//! answered from what this core kept of the last device list it verified,
//! so it works with the server out of reach. Also the team-scoped name a
//! device goes by, shared with everything that shows a teammate.

use kernel::methods::{MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use keys::roster::Roster;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::store::Secrets;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        // Who is on each team's signed list now (removed devices are not),
        // from the last list this core verified.
        id: "team/0005-members",
        sql: "CREATE TABLE team_members (
                  team TEXT NOT NULL,
                  device TEXT NOT NULL,
                  PRIMARY KEY (team, device)
              );",
    },
    Migration {
        // When this core last saw each device at work on a shared line (its
        // own syncs, the others' changes), and since when without a gap.
        id: "team/0006-seen",
        sql: "CREATE TABLE team_seen (
                  team TEXT NOT NULL,
                  device TEXT NOT NULL,
                  since_ms INTEGER NOT NULL,
                  last_ms INTEGER NOT NULL,
                  PRIMARY KEY (team, device)
              );",
    },
    Migration {
        // The person each invite link made here is for, until the device
        // that joins with it is on that person.
        id: "team/0008-person-invites",
        sql: "CREATE TABLE person_invites (
                  team TEXT NOT NULL,
                  invite TEXT NOT NULL,
                  project TEXT NOT NULL,
                  handle TEXT NOT NULL,
                  expires_ms INTEGER NOT NULL,
                  device TEXT,
                  PRIMARY KEY (team, invite)
              );",
    },
];

/// How recently a device must have been seen at work to count as online.
pub const ONLINE_MS: i64 = 5 * 60 * 1000;

/// Note that `device` was at work on `team`'s shared line at `at_ms`: it
/// synced, or a change of its came in. A gap longer than `ONLINE_MS`
/// starts a new stretch.
pub fn saw(conn: &Connection, team: &str, device: &str, at_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO team_seen (team, device, since_ms, last_ms) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (team, device) DO UPDATE SET
           since_ms = CASE WHEN ?3 - last_ms > ?4 THEN ?3 ELSE since_ms END,
           last_ms = MAX(last_ms, ?3)",
        rusqlite::params![team, device, at_ms, ONLINE_MS],
    )?;
    Ok(())
}

/// A device's presence: the server's word when it has one; otherwise
/// `online` since the start of its current stretch when this core saw it at
/// work within `ONLINE_MS` of `now`; otherwise none.
fn presence_of(
    server: Option<(String, i64)>,
    seen: Option<(i64, i64)>,
    now: i64,
) -> Option<Presence> {
    if let Some((state, since_ms)) = server {
        return Some(Presence { state, since_ms });
    }
    let (since_ms, last_ms) = seen?;
    (now - last_ms <= ONLINE_MS).then(|| Presence {
        state: "online".into(),
        since_ms,
    })
}

/// Keep a list this core just verified: its names, who is on it now, and no
/// conversation with anyone who is not.
pub fn remember(w: &mut kernel::Write<'_>, list: &Roster) -> Result<(), RpcError> {
    super::member::remember_names(w.conn(), list)?;
    remember_members(w.conn(), list)?;
    remember_invited(w.conn(), list)?;
    super::connection::end_departed(w, &list.team)
}

/// Keep who is on `list` now, the recovery key aside, in place of what was
/// kept before.
fn remember_members(conn: &Connection, list: &Roster) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM team_members WHERE team = ?1", [&list.team])?;
    let mut stmt = conn.prepare("INSERT INTO team_members (team, device) VALUES (?1, ?2)")?;
    for d in list.devices.values().filter(|d| d.id != list.recovery) {
        stmt.execute((&list.team, &d.id))?;
    }
    Ok(())
}

/// Fill in the device each person invited from here joined with, once the
/// list shows their invite used.
fn remember_invited(conn: &Connection, list: &Roster) -> rusqlite::Result<()> {
    let waiting: Vec<String> = conn
        .prepare("SELECT invite FROM person_invites WHERE team = ?1 AND device IS NULL")?
        .query_map([&list.team], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for invite in waiting {
        if let Some(device) = list.joined_with(&invite) {
            conn.execute(
                "UPDATE person_invites SET device = ?3 WHERE team = ?1 AND invite = ?2",
                (&list.team, &invite, device),
            )?;
        }
    }
    Ok(())
}

/// Who is on `team`'s list, as this core last verified it.
pub fn members_of(conn: &Connection, team: &str) -> Result<Vec<String>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT device FROM team_members WHERE team = ?1 ORDER BY device")?;
    let rows = stmt.query_map([team], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether `device` was on `team`'s list as this core last verified it.
pub fn is_member(conn: &Connection, team: &str, device: &str) -> Result<bool, RpcError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM team_members WHERE team = ?1 AND device = ?2",
            [team, device],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// The name `device` has on `team`'s signed list, as this core last
/// verified it, or none. Names are chosen by their devices, so one whose
/// skeleton another device on that list shares is followed by the device's
/// tag: a name alone never passes for someone else. Everything that shows
/// a teammate's name (`who` on sessions and messages, `team.members`) goes
/// through here.
pub fn name_on(conn: &Connection, team: &str, device: &str) -> Option<String> {
    use super::member::{device_tag, name_skeleton};
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT device, name FROM team_device_names WHERE team = ?1")
        .and_then(|mut stmt| {
            stmt.query_map([team], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .ok()?;
    let name = rows.iter().find(|(d, _)| d == device)?.1.clone();
    let skeleton = name_skeleton(&name);
    let shared = rows
        .iter()
        .any(|(d, n)| d != device && name_skeleton(n) == skeleton);
    if shared {
        Some(format!("{name} ({})", device_tag(device)))
    } else {
        Some(name)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MembersParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Presence {
    /// `connected` or `silent` (the server's word), or `online` (seen at
    /// work here lately).
    state: String,
    /// Since when, in milliseconds since the Unix epoch.
    since_ms: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Member {
    /// The device's id: the `device` a teammate's session carries.
    id: String,
    /// Its name on the team's signed list, told apart from another device
    /// using the same one; the `who` its sessions carry.
    name: Option<String>,
    /// This device.
    me: bool,
    /// What the hosting server last saw of it; failing that, `online` when
    /// this core saw it at work on a shared line in the last five minutes;
    /// otherwise none.
    presence: Option<Presence>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TeamMembers {
    team: String,
    devices: Vec<Member>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Members {
    teams: Vec<TeamMembers>,
}

fn members(conn: &Connection, me: &str, now: i64) -> Result<Members, RpcError> {
    let teams: Vec<String> = {
        let mut stmt = conn.prepare("SELECT id FROM teams ORDER BY id")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut out = Vec::new();
    for team in teams {
        let mut stmt = conn.prepare(
            "SELECT m.device, p.state, p.since_ms, s.since_ms, s.last_ms FROM team_members m
             LEFT JOIN team_presence p ON p.team = m.team AND p.device = m.device
             LEFT JOIN team_seen s ON s.team = m.team AND s.device = m.device
             WHERE m.team = ?1 ORDER BY m.device",
        )?;
        let rows = stmt.query_map([&team], |r| {
            let state: Option<String> = r.get(1)?;
            let since: Option<i64> = r.get(2)?;
            let seen_since: Option<i64> = r.get(3)?;
            let seen_last: Option<i64> = r.get(4)?;
            Ok((
                r.get::<_, String>(0)?,
                state.zip(since),
                seen_since.zip(seen_last),
            ))
        })?;
        let mut devices = Vec::new();
        for row in rows {
            let (id, server, seen) = row?;
            devices.push(Member {
                name: name_on(conn, &team, &id),
                me: id == me,
                presence: presence_of(server, seen, now),
                id,
            });
        }
        out.push(TeamMembers { team, devices });
    }
    Ok(Members { teams: out })
}

pub fn register(table: &mut MethodTable, secrets: std::sync::Arc<Secrets>) {
    table.add_migrations(MIGRATIONS);
    table.add(method(
        "team.members",
        "The teams this device belongs to and the devices on each, with their names, \
         which one is this device, and its presence: what the hosting server last \
         saw of it, or else `online` when it synced or sent a change in the last \
         five minutes.\n\n\
         Answered without reaching the server: it reflects the last device list this \
         core verified (on every sync of a shared project, and on `team.devices`).",
        move |ctx, _: MembersParams| {
            let me = secrets.device()?.id();
            ctx.kernel.read(|conn| members(conn, &me, kernel::now_ms()))
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE teams (id TEXT PRIMARY KEY);
             CREATE TABLE team_device_names (team TEXT, device TEXT, name TEXT);
             CREATE TABLE team_presence (team TEXT, device TEXT, state TEXT, since_ms INTEGER);",
        )
        .unwrap();
        for m in MIGRATIONS {
            conn.execute_batch(m.sql).unwrap();
        }
        conn
    }

    #[test]
    fn members_come_from_the_kept_list_with_names_presence_and_me() {
        let conn = db();
        conn.execute_batch(
            "INSERT INTO teams VALUES ('tm-a');
             INSERT INTO team_members VALUES ('tm-a', 'k-ada'), ('tm-a', 'k-bob');
             INSERT INTO team_device_names VALUES ('tm-a', 'k-ada', 'ada'),
               ('tm-a', 'k-bob', 'bob'), ('tm-a', 'k-gone', 'gone');
             INSERT INTO team_presence VALUES ('tm-a', 'k-bob', 'connected', 7);",
        )
        .unwrap();
        let got = serde_json::to_value(members(&conn, "k-ada", 100).unwrap()).unwrap();
        assert_eq!(
            got,
            serde_json::json!({ "teams": [{ "team": "tm-a", "devices": [
                { "id": "k-ada", "name": "ada", "me": true, "presence": null },
                { "id": "k-bob", "name": "bob", "me": false,
                  "presence": { "state": "connected", "sinceMs": 7 } },
            ]}]})
        );
        assert!(is_member(&conn, "tm-a", "k-bob").unwrap());
        assert!(!is_member(&conn, "tm-a", "k-gone").unwrap());
    }

    #[test]
    fn a_device_seen_at_work_lately_is_online_unless_the_server_says_otherwise() {
        let conn = db();
        let min = 60_000;
        saw(&conn, "tm-a", "k-bob", 10 * min).unwrap();
        saw(&conn, "tm-a", "k-bob", 12 * min).unwrap();
        saw(&conn, "tm-a", "k-bob", 11 * min).unwrap();
        let seen: (i64, i64) = conn
            .query_row("SELECT since_ms, last_ms FROM team_seen", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(
            seen,
            (10 * min, 12 * min),
            "one stretch, never back in time"
        );
        saw(&conn, "tm-a", "k-bob", 30 * min).unwrap();
        let since: i64 = conn
            .query_row("SELECT since_ms FROM team_seen", [], |r| r.get(0))
            .unwrap();
        assert_eq!(since, 30 * min, "a gap starts a new stretch");

        let online = presence_of(None, Some((30 * min, 31 * min)), 33 * min).unwrap();
        assert_eq!(
            (online.state.as_str(), online.since_ms),
            ("online", 30 * min)
        );
        assert!(presence_of(None, Some((30 * min, 31 * min)), 37 * min).is_none());
        let server = presence_of(Some(("silent".into(), 5)), Some((1, 33 * min)), 33 * min);
        assert_eq!(server.unwrap().state, "silent", "the server's word stands");
    }
}
