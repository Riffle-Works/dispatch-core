//! Whose sign-in a connection uses: the token it was given, or the
//! operator's own (Linear's read at each use, `gh`'s copied once), which
//! only the operator may ask for.

use integrate::http::Http;
use integrate::tracker::Provider;
use kernel::methods::{Ctx, Tier};
use kernel::rpc::{ErrorKind, RpcError};

use super::connect::ConnectParams;
use super::github_defaults::{self, Machine};
use super::signed;
use crate::methods::caller::is_session;
use crate::methods::project::Project;
use crate::team::store::Secrets;

/// How a connection signs in, and what it reaches.
pub struct Credentials {
    /// The token to keep; empty with `sign_in`.
    pub token: String,
    /// It uses the operator's Linear sign-in, read at each use.
    pub sign_in: bool,
    /// Linear: the team's id.
    pub team: Option<String>,
    /// GitHub: `owner/name`.
    pub repo: Option<String>,
}

pub fn credentials(
    secrets: &Secrets,
    http: &dyn Http,
    machine: &dyn Machine,
    project: &Project,
    p: &ConnectParams,
) -> Result<Credentials, RpcError> {
    if let Some(t) = &p.token
        && (t.trim().is_empty() || t.contains(char::is_whitespace))
    {
        return Err(RpcError::invalid_params("a token is one word"));
    }
    match p.provider {
        Provider::Github => {
            let (token, repo) = github_defaults::credentials(
                machine,
                project,
                p.token.as_deref(),
                p.repo.as_deref(),
            )?;
            Ok(Credentials {
                token,
                sign_in: false,
                team: None,
                repo: Some(repo),
            })
        }
        Provider::Linear => {
            let (token, sign_in, auth) = match &p.token {
                Some(t) => (t.clone(), false, t.clone()),
                None => (
                    String::new(),
                    true,
                    signed::sign_in_auth(secrets, http, kernel::now_ms())?,
                ),
            };
            let team = signed::team_id(p.team.as_deref(), &auth, http)?;
            Ok(Credentials {
                token,
                sign_in,
                team: Some(team),
                repo: p.repo.clone(),
            })
        }
    }
}

/// Refuse anyone but the operator a connection on the operator's own
/// sign-in. `gh`'s token is copied into the connection, so a script's
/// token may not ask for it either.
pub fn check_sign_in(ctx: &Ctx<'_>, p: &ConnectParams) -> Result<(), RpcError> {
    let (refused, service) = match p.provider {
        Provider::Linear => (is_session(ctx), "Linear"),
        Provider::Github => (ctx.caller.tier != Tier::Operator, "GitHub"),
    };
    if p.token.is_some() || !refused {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorKind::Forbidden,
        format!("only the operator may connect with their own {service} sign-in; pass --token"),
    ))
}
