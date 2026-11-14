//! A Linear connection that uses the operator's own sign-in instead of a
//! token of its own. It keeps no token: each use reads the sign-in from
//! the private file, refreshing an OAuth token when due, so a signed-out
//! operator shows up in `integrate.status` instead of as a silent failure.
//! Also choosing the team, and `linear.teams`.

use integrate::http::{Http, Network};
use integrate::linear::Linear;
use integrate::teams::{self, Team};
use kernel::methods::{MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::person::{self, Unrenewed};
use super::store::Linked;
use super::tools::failed;
use crate::methods::task::board::Board;
use crate::team::store::Secrets;

/// What a connection on a signed-out operator's sign-in reports.
pub const SIGNED_OUT: &str = "signed out of Linear; run `dispatch-core linear signIn`";

fn signed_out() -> RpcError {
    RpcError::new(ErrorKind::Forbidden, SIGNED_OUT)
        .hint("Run `dispatch-core linear signIn`, then sync again.")
}

/// The `Authorization` the operator's sign-in gives now, refreshed first
/// when due. Signed out, or the refresh refused, it is an error naming
/// the way back.
pub fn sign_in_auth(secrets: &Secrets, http: &dyn Http, now_ms: i64) -> Result<String, RpcError> {
    match person::renewed(secrets, http, now_ms)? {
        Ok(Some(record)) => Ok(record.auth()),
        Ok(None) => Err(signed_out()),
        Err(Unrenewed::Refused(name)) => Err(RpcError::new(
            ErrorKind::Forbidden,
            format!("Linear refused to renew {name}'s sign-in: {SIGNED_OUT}"),
        )),
        Err(Unrenewed::Unreachable(why)) => Err(RpcError::new(ErrorKind::Unavailable, why)),
    }
}

/// The `Authorization` a connection uses now: its own token, or the
/// operator's sign-in read at use.
pub fn auth(
    secrets: &Secrets,
    http: &dyn Http,
    linked: &Linked,
    now_ms: i64,
) -> Result<String, RpcError> {
    if linked.settings.sign_in {
        sign_in_auth(secrets, http, now_ms)
    } else {
        Ok(linked.token.clone())
    }
}

/// What is wrong with a connection that a pass cannot fix by itself, as
/// far as can be told without the network.
pub fn problem(secrets: &Secrets, linked: &Linked) -> Result<Option<String>, RpcError> {
    if !linked.settings.sign_in {
        return Ok(None);
    }
    Ok(person::read(secrets)?
        .is_none()
        .then(|| SIGNED_OUT.to_owned()))
}

/// The team id for a connection: an id (a UUID) as given; a key or name
/// looked up; none, the only team. Refused with the teams listed.
pub fn team_id(wanted: Option<&str>, auth: &str, http: &dyn Http) -> Result<String, RpcError> {
    if let Some(id) = wanted.filter(|w| teams::is_id(w)) {
        return Ok(id.to_owned());
    }
    let all = Linear::new(http, auth, "")
        .teams()
        .map_err(|e| failed(&e))?;
    teams::resolve(&all, wanted)
        .map(|t| t.id)
        .map_err(RpcError::invalid_params)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
struct TeamList {
    teams: Vec<Team>,
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "linear.teams",
            "The Linear teams your sign-in can see, as `KEY  Name` lines: what \
             `integrate connect --team` takes (a key, a name or an id).",
            move |_ctx, _p: NoParams| {
                let http = Network::default();
                let auth = sign_in_auth(&b.links.secrets(), &http, kernel::now_ms())?;
                let teams = Linear::new(&http, &auth, "")
                    .teams()
                    .map_err(|e| failed(&e))?;
                Ok(TeamList { teams })
            },
        )
        .render(|v| {
            let teams: Vec<Team> = serde_json::from_value(v["teams"].clone()).unwrap_or_default();
            if teams.is_empty() {
                "No teams.".into()
            } else {
                teams::lines(&teams)
            }
        }),
    );
}
