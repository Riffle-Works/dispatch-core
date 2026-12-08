//! Inviting and removing a person, and their devices in the project's team.
//!
//! A person is added to the project's line first; the device invite comes
//! after, from the team's own `team.invite`, so a project with no team
//! still takes people. Removing a person takes each device they hold off
//! the team's list, and says which it could not.

use home::people;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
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
            Ok(v) => link = v["link"].as_str().map(str::to_owned),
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

pub(super) fn remove(board: &Board, ctx: &Ctx<'_>, p: &WhoParams) -> Result<Removed, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    caller::check_manage(ctx, &project)?;
    let person = resolve(board, ctx, &project, &p.who)?.person;
    crate::methods::collection::write(
        board,
        ctx,
        &project,
        people::PERSON,
        &person.handle,
        json!({ "op": "remove" }),
    )?;
    let team = team_of(ctx, &project)?;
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
