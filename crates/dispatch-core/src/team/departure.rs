//! Departures: a server says a member left (`member.removed`) or a device
//! was signed out (`device.revoked`). The server is not trusted with the
//! keys, so its word never changes the signed device list by itself: each
//! named device becomes a departure the operator decides with `team depart`,
//! and only an approval runs the removal (a new key epoch without it).

use kernel::methods::{Access, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use kernel::{Kernel, Write};
use rusqlite::{OptionalExtension as _, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::member::{Member, remove_device};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "team/0004-departures",
    sql: "CREATE TABLE team_departures (
              team TEXT NOT NULL,
              device TEXT NOT NULL,
              name TEXT NOT NULL,
              why TEXT NOT NULL,
              at_ms INTEGER NOT NULL,
              state TEXT NOT NULL,
              PRIMARY KEY (team, device)
          );
          CREATE TABLE server_line (machine TEXT PRIMARY KEY, after INTEGER NOT NULL);",
}];

/// How many times an approved removal is tried before it is left `failed`.
const TRIES: u32 = 3;

/// A device a server says has left a team, waiting on the operator.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Departure {
    pub team: String,
    /// The key device's id.
    pub device: String,
    /// Its name on the team's list.
    pub name: String,
    /// What the server said: `member.removed` or `device.revoked`.
    pub why: String,
    pub at_ms: i64,
    /// `asked`, `removing` (approved, and the removal is running), `removed`,
    /// `kept` (denied), `failed` (approve again to retry), or `returned` (it
    /// came back before it was removed).
    pub state: String,
}

/// Ask the operator about a departure, unless it is already asked or its
/// removal is running. Emits `team.departure`.
pub fn notice(w: &mut Write<'_>, d: &Departure) -> Result<(), RpcError> {
    let changed = w.conn().execute(
        "INSERT INTO team_departures (team, device, name, why, at_ms, state)
         VALUES (?1, ?2, ?3, ?4, ?5, 'asked')
         ON CONFLICT (team, device) DO UPDATE
           SET name = excluded.name, why = excluded.why, at_ms = excluded.at_ms, state = 'asked'
           WHERE team_departures.state NOT IN ('asked', 'removing')",
        (&d.team, &d.device, &d.name, &d.why, d.at_ms),
    )?;
    if changed > 0 {
        w.emit("team.departure", d)?;
    }
    Ok(())
}

/// Drop the question about a device that came back or is already off the
/// list, so a late yes never removes a member. One whose removal is running
/// is left to it. Emits `team.departure`.
pub fn settle(w: &mut Write<'_>, team: &str, device: &str, state: &str) -> Result<(), RpcError> {
    let asked = w
        .conn()
        .query_row(
            "UPDATE team_departures SET state = ?3
             WHERE team = ?1 AND device = ?2 AND state IN ('asked', 'failed')
             RETURNING name, why, at_ms",
            (team, device, state),
            |r| {
                Ok(Departure {
                    team: team.to_owned(),
                    device: device.to_owned(),
                    name: r.get(0)?,
                    why: r.get(1)?,
                    at_ms: r.get(2)?,
                    state: state.to_owned(),
                })
            },
        )
        .optional()?;
    if let Some(d) = asked {
        w.emit("team.departure", &d)?;
    }
    Ok(())
}

fn row(r: &Row<'_>) -> rusqlite::Result<Departure> {
    Ok(Departure {
        team: r.get(0)?,
        device: r.get(1)?,
        name: r.get(2)?,
        why: r.get(3)?,
        at_ms: r.get(4)?,
        state: r.get(5)?,
    })
}

fn load(kernel: &Kernel, team: Option<&str>) -> Result<Vec<Departure>, RpcError> {
    kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT team, device, name, why, at_ms, state FROM team_departures
             WHERE ?1 IS NULL OR team = ?1 ORDER BY at_ms",
        )?;
        let rows = stmt.query_map([team], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

/// Move an open departure (`asked` or `failed`) to `state`, in one write, so
/// only one decision takes it and nothing settles it in between. Refuses one
/// that is decided, settled or being removed.
fn take(kernel: &Kernel, p: &DepartParams, state: &str) -> Result<Departure, RpcError> {
    kernel.write(|w| {
        let taken = w.conn().execute(
            "UPDATE team_departures SET state = ?3
             WHERE team = ?1 AND device = ?2 AND state IN ('asked', 'failed')",
            (&p.team, &p.device, state),
        )?;
        let found = w
            .conn()
            .query_row(
                "SELECT team, device, name, why, at_ms, state FROM team_departures
                 WHERE team = ?1 AND device = ?2",
                (&p.team, &p.device),
                row,
            )
            .optional()?
            .ok_or_else(|| {
                RpcError::not_found(format!("no departure of `{}` from `{}`", p.device, p.team))
            })?;
        if taken == 0 {
            return Err(RpcError::conflict(format!(
                "the departure of `{}` from `{}` is not waiting on a decision: it is `{}`",
                p.device, p.team, found.state
            ))
            .hint("`team departures` lists each one's state; `team remove` removes a device."));
        }
        Ok(found)
    })
}

/// End removals that did not finish: `returned` when the device connected
/// again meanwhile, else `failed`, which can be approved again. `only` names
/// one team and device; without it, every one.
fn release(w: &mut Write<'_>, only: Option<(&str, &str)>) -> Result<(), RpcError> {
    let (team, device) = only.unzip();
    w.conn().execute(
        "UPDATE team_departures AS d SET state = CASE WHEN EXISTS (
             SELECT 1 FROM team_presence p
             WHERE p.team = d.team AND p.device = d.device AND p.state = 'connected'
         ) THEN 'returned' ELSE 'failed' END
         WHERE state = 'removing' AND (?1 IS NULL OR (team = ?1 AND device = ?2))",
        (team, device),
    )?;
    Ok(())
}

/// Release every removal the last core left midway. Run as a core starts,
/// before it takes calls, when no removal can be running.
pub fn release_all(w: &mut Write<'_>) -> Result<(), RpcError> {
    release(w, None)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    team: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Departures {
    departures: Vec<Departure>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DepartParams {
    team: String,
    device: String,
    /// `approve` removes the device from the team's key; `deny` keeps it.
    choice: String,
}

/// Decide a departure still waiting on the operator. An approval takes the
/// departure first, so a device that came back is never removed, then runs
/// `remove`, trying again when it fails; a device already off the list counts
/// as removed. Each failure goes to the core's log.
fn depart(
    kernel: &Kernel,
    p: &DepartParams,
    mut remove: impl FnMut() -> Result<bool, RpcError>,
) -> Result<Departure, RpcError> {
    match p.choice.as_str() {
        "deny" => return take(kernel, p, "kept"),
        "approve" => {}
        other => {
            return Err(RpcError::invalid_params(format!(
                "`{other}` is not a choice: `approve` or `deny`"
            )));
        }
    }
    let taken = take(kernel, p, "removing")?;
    let mut attempt = 1;
    while let Err(err) = remove() {
        eprintln!(
            "team.depart: removing a device from {} failed (try {attempt} of {TRIES}): {}",
            p.team, err.message
        );
        if attempt == TRIES {
            kernel.write(|w| release(w, Some((&p.team, &p.device))))?;
            return Err(err.hint(
                "`team departures` shows its state: when `failed`, run `team depart` again to retry.",
            ));
        }
        attempt += 1;
    }
    kernel.write(|w| {
        w.conn().execute(
            "UPDATE team_departures SET state = 'removed' WHERE team = ?1 AND device = ?2",
            (&p.team, &p.device),
        )?;
        Ok(())
    })?;
    Ok(Departure {
        state: "removed".into(),
        ..taken
    })
}

pub fn register(table: &mut MethodTable, member: &Member) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<Departure>(
        "team.departure",
        "A server says a device left a team (`state` is `asked`; nothing changes until the \
         operator decides), or that question was settled without them.",
        "When `asked`, ask the person: approve with `team depart --choice approve` to remove it from the \
         team's key, or deny to keep it.",
    ));
    table.add(method(
        "team.departures",
        "Devices a server says have left a team, and what was decided.",
        |ctx, p: ListParams| {
            Ok(Departures {
                departures: load(ctx.kernel, p.team.as_deref())?,
            })
        },
    ));
    let m = member.clone();
    table.add(
        method(
            "team.depart",
            "Decide a departure a server reported: `approve` removes the device from the \
             team's key (a new epoch without it); `deny` keeps it. Refused unless the \
             departure is `asked` or `failed`.",
            move |ctx, p: DepartParams| {
                depart(ctx.kernel, &p, || {
                    remove_device(&m, ctx, &p.team, &p.device)
                })
            },
        )
        .access(Access::Decide),
    );
}

#[cfg(test)]
mod tests;
