//! What teammates sharing a project through a server see of each other's
//! work: this core's sessions published into the shared project's line, its
//! runs' logs sent to the server sealed with the team key, and reading both
//! back for a teammate's sessions and runs.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use home::Command;
use home::session::{KEEP_ENDED_MS, Seen, SessionRecord};
use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use keys::roster::{self, Roster, Stored};
use keys::seal::{Header, Sealed, open, seal};
use link::Queued;
use runner::store::Entry;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use sessions::store::{Kind, Observed, Session, State};

use super::pipe::Pipe;
use super::sealed::{SealedProject, key, roster as team_roster};
use super::{Links, outbox};
use crate::homes::Homes;
use crate::methods::machine::machine_id;
use crate::methods::task::board::cid_or_new;
use crate::team::store::Secrets;

pub const MIGRATIONS: &[kernel::store::Migration] = &[kernel::store::Migration {
    id: "link/0002-team-sharing",
    sql: "CREATE TABLE session_published (
              project TEXT NOT NULL,
              session TEXT NOT NULL,
              record TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (project, session)
          );
          CREATE TABLE runlog_sent (run TEXT PRIMARY KEY, n INTEGER NOT NULL);",
}];

/// The least time between two records of one session, unless it ended.
const EVERY_MS: i64 = 3000;
/// The most run log entries sealed into one chunk.
const CHUNK: usize = 200;
/// How many chunks `runlog.read` answers at most.
const PAGE: usize = 500;
/// The most pages and entries one read gathers, whatever the server says.
const MAX_PAGES: usize = 100;
const MAX_ENTRIES: usize = 50_000;

/// Whether `run` is an id the server takes: `[A-Za-z0-9_-]{1,64}`.
pub fn run_id_ok(run: &str) -> bool {
    !run.is_empty()
        && run.len() <= 64
        && run
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn internal(what: &str, e: impl std::fmt::Display) -> RpcError {
    RpcError::internal(format!("{what}: {e}"))
}

/// The record of a session working on a project: as a run's session, or
/// holding one of its claims.
fn record_of(
    me: &str,
    s: &Session,
    run: Option<&runner::model::Run>,
    claimed: Option<&String>,
) -> SessionRecord {
    SessionRecord {
        machine: me.to_owned(),
        session: s.id.clone(),
        kind: sessions::store::text(&s.kind),
        client: s.client.clone(),
        label: s.label.clone(),
        state: s.state.map(|st| sessions::store::text(&st)),
        task: run.map(|r| r.task.clone()).or_else(|| claimed.cloned()),
        run: run.map(|r| r.id.clone()),
        started_ms: s.started_at_ms,
        ended_ms: s.ended_at_ms,
    }
}

/// Queue a record for each of this core's sessions working on `project`
/// whose record changed: at once when it is new or ended, otherwise at
/// most once every few seconds, so a busy session does not flood the line.
pub fn publish_sessions(kernel: &Kernel, homes: &Homes, project: &str) -> Result<(), RpcError> {
    let claims: BTreeMap<String, String> = homes.with(project, |log| {
        Ok(log
            .state()
            .claims
            .values()
            .map(|c| (c.holder.clone(), c.task.clone()))
            .collect())
    })?;
    let now = kernel::now_ms();
    kernel.write(|w| {
        let conn = w.conn();
        let me = machine_id(conn)?;
        let runs: Vec<runner::model::Run> = runner::store::list(conn)?
            .into_iter()
            .filter(|r| r.project == project)
            .collect();
        let reader = sessions::store::Reader {
            operator: String::new(),
        };
        for s in reader.list(conn)? {
            let run = runner::store::run_of_session(conn, &s.id)?
                .and_then(|(id, _)| runs.iter().find(|r| r.id == id));
            let claimed = claims.get(&s.id);
            if run.is_none() && claimed.is_none() {
                continue;
            }
            let record = record_of(&me, &s, run, claimed);
            let text = serde_json::to_string(&record).map_err(|e| internal("record", e))?;
            if !due(conn, project, &s.id, &text, record.ended_ms.is_some(), now)? {
                continue;
            }
            let queued = Queued {
                cid: cid_or_new(None),
                actor: "system:sessions".into(),
                at_ms: now,
                command: Command::Session {
                    device: None,
                    record,
                },
            };
            outbox::queue(conn, project, &queued)?;
            conn.execute(
                "INSERT OR REPLACE INTO session_published (project, session, record, at_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                (project, &s.id, &text, now),
            )?;
        }
        Ok(())
    })
}

/// Whether a session's record `text` should go out now.
fn due(
    conn: &Connection,
    project: &str,
    session: &str,
    text: &str,
    ended: bool,
    now: i64,
) -> Result<bool, RpcError> {
    let last: Option<(String, i64)> = conn
        .query_row(
            "SELECT record, at_ms FROM session_published WHERE project = ?1 AND session = ?2",
            (project, session),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match last {
        None => true,
        Some((sent, _)) if sent == text => false,
        Some((_, at)) => ended || now - at >= EVERY_MS,
    })
}

/// Send each new entry of this core's runs in `project` to the server,
/// sealed with the team key in chunks under the run's id.
pub async fn upload_runlogs(
    kernel: &Kernel,
    secrets: &Secrets,
    pipe: &mut Pipe,
    project: &SealedProject,
) -> Result<(), RpcError> {
    let runs: Vec<String> = kernel.read(|c| {
        Ok(runner::store::list(c)?
            .into_iter()
            .filter(|r| r.project == project.local && run_id_ok(&r.id))
            .map(|r| r.id)
            .collect())
    })?;
    let mut devices: Option<Roster> = None;
    for run in runs {
        loop {
            let entries = kernel.read(|c| {
                let sent: Option<i64> = c
                    .query_row("SELECT n FROM runlog_sent WHERE run = ?1", [&run], |r| {
                        r.get(0)
                    })
                    .optional()?;
                let sent = u64::try_from(sent.unwrap_or(0)).unwrap_or(0);
                runner::store::entries(c, &run, sent)
            })?;
            if entries.is_empty() {
                break;
            }
            let batch: Vec<Entry> = entries.into_iter().take(CHUNK).collect();
            let upto = batch.last().map_or(0, |e| e.n);
            if devices.is_none() {
                devices = Some(team_roster(pipe, &project.team).await?);
            }
            let Some(list) = devices.as_ref() else { break };
            let me = secrets.device()?;
            let team_key = key(pipe, secrets, &me, list, list.epoch).await?;
            let plain = serde_json::to_vec(&json!({ "entries": batch }))
                .map_err(|e| internal("run log", e))?;
            let header = Header {
                team: project.team.clone(),
                project: run.clone(),
                device: me.id(),
                epoch: list.epoch,
                outer: team_key.outer_id(&format!("runlog:{run}:{upto}")),
            };
            let sealed = seal(&team_key, header, &plain, &me).map_err(|e| internal("seal", e.0))?;
            pipe.call("runlog.append", json!({ "run": run, "sealed": sealed }))
                .await?;
            kernel.write(|w| {
                w.conn().execute(
                    "INSERT OR REPLACE INTO runlog_sent (run, n) VALUES (?1, ?2)",
                    (&run, i64::try_from(upto).unwrap_or(i64::MAX)),
                )?;
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Where a teammate's run's log may be: (machine, team) pairs, the likely
/// first, and the device that published the run's sessions, when known.
type RunHomes = (Vec<(String, String)>, Option<String>);

/// Teammates' sessions and runs, read from the projects this core shares.
#[derive(Debug)]
pub struct Shared {
    pub kernel: Weak<Kernel>,
    pub homes: Arc<Homes>,
    pub links: Arc<Links>,
}

impl Shared {
    fn kernel(&self) -> Result<Arc<Kernel>, RpcError> {
        self.kernel
            .upgrade()
            .ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "the core is stopping"))
    }

    /// Every project's published sessions, by board key.
    fn published(&self, conn: &Connection) -> Result<BTreeMap<String, Seen>, RpcError> {
        let projects: Vec<String> = {
            let mut stmt = conn.prepare("SELECT id FROM projects")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut all: BTreeMap<String, Seen> = BTreeMap::new();
        for project in projects {
            let seen = self
                .homes
                .with(&project, |log| Ok(log.state().sessions.clone()))?;
            for (key, s) in seen {
                if all.get(&key).is_none_or(|held| held.at_ms < s.at_ms) {
                    all.insert(key, s);
                }
            }
        }
        Ok(all)
    }

    /// The sealed projects and their team, as (machine, team), the ones whose
    /// board has a session of `run` first, with that run's publishing device.
    fn run_homes(&self, kernel: &Kernel, run: &str) -> Result<RunHomes, RpcError> {
        let projects: Vec<(String, String, String)> = kernel.read(|c| {
            let mut stmt = c.prepare(
                "SELECT id, home_machine, team FROM projects
                 WHERE team IS NOT NULL AND home_machine IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })?;
        let mut order = Vec::new();
        let mut devices = std::collections::BTreeSet::new();
        for (local, machine, team) in projects {
            let found: Vec<String> = self.homes.with(&local, |log| {
                Ok(log
                    .state()
                    .sessions
                    .values()
                    .filter(|s| s.record.run.as_deref() == Some(run))
                    .filter_map(|s| s.device.clone())
                    .collect())
            })?;
            let place = (machine, team);
            if order.contains(&place) {
                continue;
            }
            if found.is_empty() {
                order.push(place);
            } else {
                devices.extend(found);
                order.insert(0, place);
            }
        }
        // A run's log is read only from the one device whose sessions name
        // it. None, or two devices claiming one run, and nothing is trusted.
        let owner = (devices.len() == 1)
            .then(|| devices.into_iter().next())
            .flatten();
        Ok((order, owner))
    }

    fn team_list(&self, machine: &str, team: &str) -> Result<Roster, RpcError> {
        let answer = self
            .links
            .call(machine, "team.roster", json!({ "team": team }))?;
        let chain: Vec<Stored> =
            serde_json::from_value(answer["entries"].clone()).map_err(|e| internal("roster", e))?;
        roster::verify(&chain).map_err(|e| RpcError::conflict(format!("device list: {}", e.0)))
    }

    /// Open one sealed run log chunk: for `team` and `run`, sent by `owner`,
    /// the one device whose sessions name the run. With no owner, nothing.
    fn open_chunk(
        &self,
        list: &Roster,
        team: &str,
        run: &str,
        owner: Option<&str>,
        chunk: &Value,
    ) -> Option<Vec<Entry>> {
        let sealed: Sealed = serde_json::from_value(chunk["sealed"].clone()).ok()?;
        let header = &sealed.header;
        if header.team != team || header.project != run {
            return None;
        }
        if owner != Some(header.device.as_str()) {
            return None;
        }
        let at_ms = chunk["atMs"].as_i64().unwrap_or(i64::MAX);
        let sender = list.sender(&header.device, header.epoch, at_ms)?;
        let team_key = self.links.secrets().team_key(team, header.epoch).ok()??;
        let plain = open(&team_key, &sealed, sender).ok()?;
        let body: Value = serde_json::from_slice(&plain).ok()?;
        serde_json::from_value(body["entries"].clone()).ok()
    }
}

impl sessions::Teammates for Shared {
    fn sessions(&self, conn: &Connection) -> Result<Vec<Session>, RpcError> {
        let me = machine_id(conn)?;
        let my_device = self.links.secrets().device()?.id();
        let now = kernel::now_ms();
        let mut out = Vec::new();
        for (key, seen) in self.published(conn)? {
            let mine = match &seen.device {
                Some(device) => *device == my_device,
                None => seen.record.machine == me,
            };
            let ended = seen.record.ended_ms.is_some();
            if mine || (ended && now - seen.at_ms >= KEEP_ENDED_MS) {
                continue;
            }
            out.push(teammate(key, seen));
        }
        Ok(out)
    }
}

/// A teammate's published session as this core lists it.
fn teammate(key: String, seen: Seen) -> Session {
    let r = seen.record;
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
        task: r.task,
        run: r.run,
    }
}

impl runner::RemoteLog for Shared {
    fn read(&self, run: &str, after_chunk: u64) -> Result<Option<(Vec<Entry>, u64)>, RpcError> {
        if !run_id_ok(run) {
            return Ok(None);
        }
        let kernel = self.kernel()?;
        let (places, owner) = self.run_homes(&kernel, run)?;
        for (machine, team) in places {
            let mut cursor = after_chunk;
            let mut entries: BTreeMap<u64, Entry> = BTreeMap::new();
            let mut list = None;
            for _ in 0..MAX_PAGES {
                let params = json!({ "run": run, "after": cursor });
                let answer = match self.links.call(&machine, "runlog.read", params) {
                    Ok(answer) => answer,
                    Err(e) if e.kind == ErrorKind::MethodNotFound => break,
                    Err(e) => return Err(e),
                };
                let chunks = answer["entries"].as_array().cloned().unwrap_or_default();
                if chunks.is_empty() {
                    break;
                }
                if list.is_none() {
                    list = Some(self.team_list(&machine, &team)?);
                }
                let Some(list) = list.as_ref() else { break };
                let before = cursor;
                for chunk in &chunks {
                    // Chunks come in order, each past the last; anything else
                    // ends the read with what was gathered.
                    match chunk["n"].as_u64() {
                        Some(n) if n > cursor => cursor = n,
                        _ => break,
                    }
                    for entry in self
                        .open_chunk(list, &team, run, owner.as_deref(), chunk)
                        .into_iter()
                        .flatten()
                    {
                        entries.entry(entry.n).or_insert(entry);
                    }
                }
                if cursor == before || chunks.len() < PAGE || entries.len() >= MAX_ENTRIES {
                    break;
                }
            }
            if cursor > after_chunk || after_chunk > 0 {
                return Ok(Some((entries.into_values().collect(), cursor)));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_what_the_server_takes() {
        assert!(run_id_ok("r-3f9a1c2b"));
        assert!(run_id_ok(&"a".repeat(64)));
        for bad in ["", "../x", "r 1", "r/1", &"a".repeat(65)] {
            assert!(!run_id_ok(bad), "{bad}");
        }
    }
}
