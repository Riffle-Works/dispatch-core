//! Inviting and removing a person, and their devices in the project's team.
//!
//! A person is added to the project's line first; the device invite comes
//! after, from the team's own `team.invite`, so a project with no team
//! still takes people. The device that joins with a person's link is put on
//! that person ([`settle_invites`]): it is how their computer is known to be
//! theirs whatever its user name, and what removing them takes off the team.
//! Removing a person takes each device they hold off the team's list, and
//! says which it could not.

use home::people;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use keys::invite::InviteSecret;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use super::{Fields, InviteParams, PersonView, WhoParams, put, resolve};
use crate::methods::caller;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Invited {
    person: PersonView,
    /// The project's team, when it is in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    team: Option<String>,
    /// The one-time link their first device joins the team with.
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    /// Why no link was made, when the project is in a team.
    #[serde(skip_serializing_if = "Option::is_none")]
    invite_error: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeviceOutcome {
    device: String,
    removed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Removed {
    handle: String,
    /// Each of their devices, and whether it left the team.
    devices: Vec<DeviceOutcome>,
}

/// The team a project is in, if any.
pub(super) fn team_of(ctx: &Ctx<'_>, project: &Project) -> Result<Option<String>, RpcError> {
    ctx.kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT team FROM projects WHERE id = ?1",
                [&project.id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    })
}

fn call(ctx: &Ctx<'_>, method: &str, params: Value) -> Result<Value, RpcError> {
    ctx.kernel.table().call(ctx, method, params)
}

pub(super) fn invite(board: &Board, ctx: &Ctx<'_>, p: InviteParams) -> Result<Invited, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    caller::check_manage(ctx, &project)?;
    if !people::valid_handle(&p.handle) {
        return Err(RpcError::invalid_params(
            "a handle is up to 39 lower case letters, digits, `.`, `_` or `-`",
        ));
    }
    // By id, not by name: an invite never replaces a person.
    let held = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(state
                .collections
                .get(people::PERSON)
                .and_then(|items| items.get(&p.handle))
                .is_some_and(|item| !item.removed))
        })
    })?;
    if held {
        return Err(RpcError::conflict(format!(
            "`{}` is already one of `{}`'s people",
            p.handle, project.name
        )));
    }
    let hours = p.hours;
    let handle = p.handle.clone();
    let mut value = super::fields_of!(p).into_map()?;
    value.retain(|_, v| !v.is_null());
    value.insert("handle".into(), json!(handle));
    let person = put(
        board,
        ctx,
        &project,
        &handle,
        json!({ "op": "put", "value": value }),
    )?;
    let team = team_of(ctx, &project)?;
    let (mut link, mut invite_error) = (None, None);
    if let Some(team) = &team {
        match call(ctx, "team.invite", json!({ "team": team, "hours": hours })) {
            Ok(v) => {
                link = v["link"].as_str().map(str::to_owned);
                if let Some(link) = &link {
                    remember_invite(ctx, &project, &handle, link, v["expiresMs"].as_i64())?;
                }
            }
            Err(e) => invite_error = Some(e.message),
        }
    }
    Ok(Invited {
        person,
        team,
        link,
        invite_error,
    })
}

/// Keep whose link this is, by its invite's id: never the link's secret.
fn remember_invite(
    ctx: &Ctx<'_>,
    project: &Project,
    handle: &str,
    link: &str,
    expires_ms: Option<i64>,
) -> Result<(), RpcError> {
    let (team, _, secret) = InviteSecret::parse(link).map_err(|e| RpcError::internal(e.0))?;
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO person_invites (team, invite, project, handle, expires_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                &team,
                secret.id(),
                &project.id,
                handle,
                expires_ms.unwrap_or_default(),
            ),
        )?;
        Ok(())
    })
}

/// A person whose link was used, and the device that used it.
struct Joined {
    team: String,
    invite: String,
    project: String,
    handle: String,
    device: String,
}

/// Put each device that joined with a person's link on that person. The
/// core that made the link does it: the team's signed list says which device
/// used it, so nobody's word is taken for whose computer it is.
pub(super) fn settle_invites(board: &Board, ctx: &Ctx<'_>) -> Result<(), RpcError> {
    let joined: Vec<Joined> = ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT team, invite, project, handle, device FROM person_invites
             WHERE device IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Joined {
                team: r.get(0)?,
                invite: r.get(1)?,
                project: r.get(2)?,
                handle: r.get(3)?,
                device: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    for j in joined {
        match add_device(board, ctx, &j) {
            Ok(()) => {}
            // The person or project is gone, or the device is another's.
            Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Conflict) => {
                crate::server::log(&format!("invite of {}: {}", j.handle, e.message));
            }
            // Out of reach for now: the next pass tries again.
            Err(e) => return Err(e),
        }
        ctx.kernel.write(|w| {
            w.conn().execute(
                "DELETE FROM person_invites WHERE team = ?1 AND invite = ?2",
                (&j.team, &j.invite),
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

fn add_device(board: &Board, ctx: &Ctx<'_>, j: &Joined) -> Result<(), RpcError> {
    let project = Board::project(ctx, &j.project)?;
    let mut devices = resolve(board, ctx, &project, &j.handle)?.person.devices;
    if devices.contains(&j.device) {
        return Ok(());
    }
    devices.push(j.device.clone());
    put(
        board,
        ctx,
        &project,
        &j.handle,
        json!({ "op": "patch", "fields": { "devices": devices } }),
    )?;
    Ok(())
}

/// The timer's pass. A failure is logged, never fatal.
pub fn run_due(kernel: &Kernel, board: &Board) {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    if let Err(e) = settle_invites(board, &ctx) {
        crate::server::log(&format!("invited people: {}", e.message));
    }
}

pub(super) fn remove(board: &Board, ctx: &Ctx<'_>, p: &WhoParams) -> Result<Removed, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    caller::check_manage(ctx, &project)?;
    let team = team_of(ctx, &project)?;
    if let Some(team) = &team {
        // Someone who joined a moment ago is removed whole. With the team
        // out of reach this only finds what is already known.
        let _ = call(ctx, "team.devices", json!({ "team": team }));
        settle_invites(board, ctx)?;
    }
    let person = resolve(board, ctx, &project, &p.who)?.person;
    crate::methods::collection::write(
        board,
        ctx,
        &project,
        people::PERSON,
        &person.handle,
        json!({ "op": "remove" }),
    )?;
    let devices = person
        .devices
        .iter()
        .map(|device| {
            let Some(team) = &team else {
                return DeviceOutcome {
                    device: device.clone(),
                    removed: false,
                    error: Some("the project is in no team".into()),
                };
            };
            let outcome = call(
                ctx,
                "team.remove",
                json!({ "team": team, "device": device }),
            );
            DeviceOutcome {
                device: device.clone(),
                removed: outcome.is_ok(),
                error: outcome.err().map(|e| e.message),
            }
        })
        .collect();
    Ok(Removed {
        handle: person.handle,
        devices,
    })
}
