//! Following a server's naming of each team's lead.
//!
//! The server cannot write into a sealed project's line, so it only
//! advises: this core tells it, in the clear, whether its Overseer is
//! willing (`presence.willing`), and reads back which key device the server
//! named (`lead.named`, recorded by `line`). When that is this core's own
//! key device and its Overseer is willing, it names itself lead in each of
//! the team's sealed projects, compare-and-set against the lead the board
//! shows, so two cores racing cannot both win. A refusal means re-read and
//! try once more; then it waits for the next naming. Every other core only
//! records the fact, which never changes a board by itself.

use std::collections::BTreeMap;

use home::Command;
use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::json;

use super::outbox;
use super::pipe::Pipe;
use crate::homes::Homes;
use crate::methods::machine::machine_id;
use crate::methods::overseer::willing;
use crate::team::store::Secrets;

/// How many times a core names itself in one project for one naming: once,
/// and once more after a refusal.
const TRIES: u32 = 2;

/// Record the server's latest naming for `team` (fact number `n`).
pub fn record(
    w: &mut kernel::Write<'_>,
    team: &str,
    device: Option<&str>,
    n: u64,
    at_ms: i64,
) -> Result<(), RpcError> {
    w.conn().execute(
        "INSERT OR REPLACE INTO overseer_named (team, device, n, at_ms) VALUES (?1, ?2, ?3, ?4)",
        (team, device, i64::try_from(n).unwrap_or(i64::MAX), at_ms),
    )?;
    Ok(())
}

/// Whether to name this core lead in one project now: it does not lead
/// there yet, no naming of its own is already on its way, and it has tries
/// left for this naming.
pub fn should_claim(leads: bool, pending: bool, tries: u32) -> bool {
    !leads && !pending && tries < TRIES
}

/// The teams on `machine` whose latest naming is `device`, with the fact's
/// number.
fn named_here(
    kernel: &Kernel,
    machine: &str,
    device: &str,
) -> Result<Vec<(String, i64)>, RpcError> {
    kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT n.team, n.n FROM overseer_named n JOIN teams t ON t.id = n.team
             WHERE t.machine = ?1 AND n.device = ?2",
        )?;
        let rows = stmt.query_map([machine, device], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

/// The sealed projects homed on `machine` for `team`.
fn projects(kernel: &Kernel, machine: &str, team: &str) -> Result<Vec<String>, RpcError> {
    kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT id FROM projects WHERE home_machine = ?1 AND team = ?2")?;
        let rows = stmt.query_map([machine, team], |r| r.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

/// The lead as this machine holds the project's line, and whether a
/// naming is still queued for it.
fn lead_of(
    kernel: &Kernel,
    homes: &Homes,
    project: &str,
) -> Result<(Option<String>, bool), RpcError> {
    kernel.read(|conn| {
        let pending = outbox::queued(conn, project)?
            .iter()
            .any(|q| matches!(q.command, Command::Lead { .. }));
        let lead = homes.with(project, |log| {
            Ok(log.state().lead.as_ref().map(|l| l.core.clone()))
        })?;
        Ok((lead, pending))
    })
}

/// Count one try at naming this core in `project` for fact `n`; returns
/// the tries made before it.
fn tried(kernel: &Kernel, project: &str, n: i64) -> Result<u32, RpcError> {
    kernel.write(|w| {
        let before: u32 = w
            .conn()
            .query_row(
                "SELECT tries FROM overseer_lead_tries WHERE project = ?1 AND n = ?2",
                (project, n),
                |r| r.get(0),
            )
            .unwrap_or(0);
        if before < TRIES {
            w.conn().execute(
                "INSERT OR REPLACE INTO overseer_lead_tries (project, n, tries) VALUES (?1, ?2, ?3)",
                (project, n, before + 1),
            )?;
        }
        Ok(before)
    })
}

/// Name this core lead in each project of each team the server named it
/// for, when its Overseer is willing.
pub fn claim(
    kernel: &Kernel,
    homes: &Homes,
    secrets: &Secrets,
    machine: &str,
) -> Result<(), RpcError> {
    if !kernel.read(willing)? {
        return Ok(());
    }
    let me_key = secrets.device()?.id();
    let teams = named_here(kernel, machine, &me_key)?;
    if teams.is_empty() {
        return Ok(());
    }
    let me = kernel.read(machine_id)?;
    for (team, n) in teams {
        for project in projects(kernel, machine, &team)? {
            let (lead, pending) = lead_of(kernel, homes, &project)?;
            let leads = lead.as_deref() == Some(me.as_str());
            if !should_claim(leads, pending, 0) || tried(kernel, &project, n)? >= TRIES {
                continue;
            }
            // A refusal counts as the try; the next round re-reads the lead.
            let _ = kernel.call(
                runner::operator(),
                "overseer.lead",
                json!({ "project": project, "previous": lead }),
            );
        }
    }
    Ok(())
}

/// Tell the server whether this core's Overseer is willing to lead, for
/// each team this core holds there, whenever it differs from what this
/// pipe last said. A server without the method is left alone.
pub async fn report(
    kernel: &Kernel,
    machine: &str,
    pipe: &mut Pipe,
    said: &mut BTreeMap<String, bool>,
) -> Result<(), RpcError> {
    let now = kernel.read(willing)?;
    let teams: Vec<String> = kernel.read(|conn| {
        let mut stmt = conn.prepare("SELECT id FROM teams WHERE machine = ?1")?;
        let rows = stmt.query_map([machine], |r| r.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })?;
    for team in teams {
        if said.get(&team) == Some(&now) {
            continue;
        }
        match pipe
            .call("presence.willing", json!({ "team": team, "willing": now }))
            .await
        {
            Ok(_) => {}
            Err(e) if e.kind == ErrorKind::MethodNotFound => {}
            Err(e) if e.kind == ErrorKind::Unavailable => return Err(e),
            // Not proved yet, say: try again next round.
            Err(_) => continue,
        }
        said.insert(team, now);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_claims_once_and_retries_once_and_never_while_it_leads() {
        assert!(should_claim(false, false, 0));
        assert!(should_claim(false, false, 1), "one retry after a refusal");
        assert!(!should_claim(false, false, 2), "then it waits");
        assert!(!should_claim(true, false, 0), "already the lead");
        assert!(!should_claim(false, true, 0), "its naming is on its way");
    }
}
