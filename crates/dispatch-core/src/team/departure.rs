//! Departures: a server says a member left (`member.removed`) or a device
//! was signed out (`device.revoked`). The server is not trusted with the
//! keys, so its word never changes the signed device list by itself: each
//! named device becomes a departure the operator decides with `team depart`,
//! and only an approval runs the removal (a new key epoch without it).

use kernel::Write;
use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension as _;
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
    /// `asked`, `removed`, `kept` (denied), `failed`, or `returned` (it came
    /// back before anyone decided).
    pub state: String,
}

/// Ask the operator about a departure, unless it is already asked. Emits
/// `team.departure`.
pub fn notice(w: &mut Write<'_>, d: &Departure) -> Result<(), RpcError> {
    let changed = w.conn().execute(
        "INSERT INTO team_departures (team, device, name, why, at_ms, state)
         VALUES (?1, ?2, ?3, ?4, ?5, 'asked')
         ON CONFLICT (team, device) DO UPDATE
           SET name = excluded.name, why = excluded.why, at_ms = excluded.at_ms, state = 'asked'
           WHERE team_departures.state != 'asked'",
        (&d.team, &d.device, &d.name, &d.why, d.at_ms),
    )?;
    if changed > 0 {
        w.emit("team.departure", d)?;
    }
    Ok(())
}

/// Drop the question about a device that came back or is already off the
/// list, so a late yes never removes a member. Emits `team.departure`.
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

fn load(ctx: &Ctx<'_>, team: Option<&str>) -> Result<Vec<Departure>, RpcError> {
    ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT team, device, name, why, at_ms, state FROM team_departures
             WHERE ?1 IS NULL OR team = ?1 ORDER BY at_ms",
        )?;
        let rows = stmt.query_map([team], |r| {
            Ok(Departure {
                team: r.get(0)?,
                device: r.get(1)?,
                name: r.get(2)?,
                why: r.get(3)?,
                at_ms: r.get(4)?,
                state: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

fn set_state(ctx: &Ctx<'_>, team: &str, device: &str, state: &str) -> Result<(), RpcError> {
    ctx.kernel.write(|w| {
        w.conn().execute(
            "UPDATE team_departures SET state = ?1 WHERE team = ?2 AND device = ?3",
            (state, team, device),
        )?;
        Ok(())
    })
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

/// Decide a departure. An approval removes the device, re-reading the list
/// and trying again when a removal fails; a device already off the list
/// counts as removed. Each failure goes to the core's log.
fn depart(member: &Member, ctx: &Ctx<'_>, p: &DepartParams) -> Result<Departure, RpcError> {
    let found = load(ctx, Some(&p.team))?
        .into_iter()
        .find(|d| d.device == p.device)
        .ok_or_else(|| {
            RpcError::not_found(format!("no departure of `{}` from `{}`", p.device, p.team))
        })?;
    let state = match p.choice.as_str() {
        "deny" => "kept",
        "approve" => {
            let mut last = None;
            for attempt in 1..=TRIES {
                match remove_device(member, ctx, &p.team, &p.device) {
                    Ok(_) => {
                        last = None;
                        break;
                    }
                    Err(e) => {
                        eprintln!(
                            "team.depart: removing a device from {} failed (try {attempt} of \
                             {TRIES}): {}",
                            p.team, e.message
                        );
                        last = Some(e);
                    }
                }
            }
            if let Some(err) = last {
                set_state(ctx, &p.team, &p.device, "failed")?;
                return Err(err.hint("Run `team depart` again to retry."));
            }
            "removed"
        }
        other => {
            return Err(RpcError::invalid_params(format!(
                "`{other}` is not a choice: `approve` or `deny`"
            )));
        }
    };
    set_state(ctx, &p.team, &p.device, state)?;
    Ok(Departure {
        state: state.into(),
        ..found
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
                departures: load(ctx, p.team.as_deref())?,
            })
        },
    ));
    let m = member.clone();
    table.add(
        method(
            "team.depart",
            "Decide a departure a server reported: `approve` removes the device from the \
             team's key (a new epoch without it); `deny` keeps it.",
            move |ctx, p: DepartParams| depart(&m, ctx, &p),
        )
        .access(Access::Decide),
    );
}
