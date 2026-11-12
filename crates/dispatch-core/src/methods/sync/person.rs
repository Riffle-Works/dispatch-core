//! The operator's own Linear sign-in, so the sync's edits they made show
//! in Linear as theirs and not the app's.
//!
//! Two ways in, both operator-only: a personal API key (Linear → Settings
//! → Security & access → Personal API keys), checked by asking Linear who
//! it belongs to; or OAuth with PKCE (`linear.signIn` with no key gives
//! the consent address, `linear.signInFinish` takes the address the
//! browser lands on). Linear has no device flow. The sign-in lives in this
//! core's private state as a `0600` file, never in the database, the
//! board, a log or an event, and no answer shows its token.

use integrate::http::{Http, Network};
use integrate::linear::Linear;
use integrate::oauth::{self, Grant, Pending};
use integrate::tracker::ErrorKind;
use integrate::workspace::{Viewer, Workspace};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::caller::principal;
use crate::methods::task::board::Board;
use crate::team::store::Secrets;

const FILE: &str = "linear-person.json";
const PENDING: &str = "linear-signin.json";

/// A sign-in as kept on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// `apiKey` or `oauth`.
    pub kind: String,
    /// The API key, for `apiKey`.
    #[serde(default)]
    pub key: Option<String>,
    /// The tokens, for `oauth`.
    #[serde(default)]
    pub grant: Option<Grant>,
    #[serde(default)]
    pub client_id: Option<String>,
    pub viewer: Viewer,
    /// The board actor whose edits go out as this person.
    pub actor: String,
    pub signed_in_ms: i64,
}

impl Record {
    /// The `Authorization` header Linear wants for it.
    pub fn auth(&self) -> String {
        match &self.grant {
            Some(g) => format!("Bearer {}", g.access_token),
            None => self.key.clone().unwrap_or_default(),
        }
    }
}

/// A sign-in as the API shows it: never its token.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInView {
    pub signed_in: bool,
    pub kind: Option<String>,
    pub person: Option<Viewer>,
    /// The board actor whose edits go out as this person.
    pub actor: Option<String>,
    /// For OAuth: when the access token runs out (it refreshes itself).
    pub expires_at_ms: Option<i64>,
    /// For a started OAuth sign-in: open this, approve, and pass the
    /// address the browser lands on to `linear.signInFinish`.
    pub authorize_url: Option<String>,
    pub notice: String,
}

const NOTICE: &str = "Edits you make on the board go to Linear as you while signed in; \
                      agents' and the sync's own edits still go as the connection.";

fn view(r: Option<&Record>) -> SignInView {
    SignInView {
        signed_in: r.is_some(),
        kind: r.map(|r| r.kind.clone()),
        person: r.map(|r| r.viewer.clone()),
        actor: r.map(|r| r.actor.clone()),
        expires_at_ms: r.and_then(|r| r.grant.as_ref().map(|g| g.expires_at_ms)),
        authorize_url: None,
        notice: NOTICE.into(),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(text: &str, what: &str) -> Result<T, RpcError> {
    serde_json::from_str(text).map_err(|e| RpcError::internal(format!("{what}: {e}")))
}

fn json<T: Serialize>(value: &T) -> Result<String, RpcError> {
    serde_json::to_string(value).map_err(|e| RpcError::internal(e.to_string()))
}

fn failed(e: &integrate::tracker::TrackerError) -> RpcError {
    match e.kind {
        ErrorKind::Auth => RpcError::new(kernel::rpc::ErrorKind::Forbidden, e.message.clone()),
        _ => RpcError::new(kernel::rpc::ErrorKind::Unavailable, e.message.clone()),
    }
}

fn read(secrets: &Secrets) -> Result<Option<Record>, RpcError> {
    secrets
        .read_private(FILE)?
        .map(|t| parse(&t, "the Linear sign-in"))
        .transpose()
}

fn save(secrets: &Secrets, record: &Record) -> Result<SignInView, RpcError> {
    secrets.write_private(FILE, &json(record)?)?;
    Ok(view(Some(record)))
}

/// Sign in with a personal API key: ask Linear who it is, then keep it.
pub fn sign_in_key(
    secrets: &Secrets,
    linear: &dyn Workspace,
    key: &str,
    actor: &str,
    now_ms: i64,
) -> Result<SignInView, RpcError> {
    let viewer = linear.viewer().map_err(|e| failed(&e))?;
    save(
        secrets,
        &Record {
            kind: "apiKey".into(),
            key: Some(key.to_owned()),
            grant: None,
            client_id: None,
            viewer,
            actor: actor.to_owned(),
            signed_in_ms: now_ms,
        },
    )
}

/// Start an OAuth sign-in: keep the verifier and state, give the address.
pub fn start(
    secrets: &Secrets,
    random: &[u8; 64],
    client_id: &str,
    redirect: &str,
    now_ms: i64,
) -> Result<SignInView, RpcError> {
    let (pending, url) = oauth::start(random, client_id, redirect, now_ms);
    secrets.write_private(PENDING, &json(&pending)?)?;
    let mut answer = view(read(secrets)?.as_ref());
    answer.authorize_url = Some(url);
    Ok(answer)
}

/// Finish an OAuth sign-in from the address the browser landed on.
pub fn finish(
    secrets: &Secrets,
    http: &dyn Http,
    url: &str,
    actor: &str,
    now_ms: i64,
) -> Result<SignInView, RpcError> {
    let pending: Pending = secrets
        .read_private(PENDING)?
        .map(|t| parse(&t, "the started sign-in"))
        .transpose()?
        .filter(|p: &Pending| p.expires_at_ms > now_ms)
        .ok_or_else(|| {
            RpcError::not_found("no Linear sign-in is waiting, or it is over 10 minutes old")
                .hint("Run `dispatch-core linear signIn` again.")
        })?;
    let (code, state) = oauth::callback(url).map_err(RpcError::invalid_params)?;
    if !oauth::same(&state, &pending.state) {
        return Err(RpcError::invalid_params(
            "that address is from another sign-in; use the latest one",
        ));
    }
    secrets.remove_private(PENDING)?;
    let grant = oauth::exchange(http, &pending, &code, now_ms).map_err(|e| failed(&e))?;
    let linear = Linear::new(http, &format!("Bearer {}", grant.access_token), "");
    let viewer = linear.viewer().map_err(|e| failed(&e))?;
    save(
        secrets,
        &Record {
            kind: "oauth".into(),
            key: None,
            grant: Some(grant),
            client_id: Some(pending.client_id),
            viewer,
            actor: actor.to_owned(),
            signed_in_ms: now_ms,
        },
    )
}

/// The sign-in to use now, refreshed first when its token is due. A
/// refresh Linear refuses ends the sign-in: the connection's token is used
/// from then on, and `errors` says so.
pub fn current(
    secrets: &Secrets,
    http: &dyn Http,
    now_ms: i64,
    errors: &mut Vec<String>,
) -> Result<Option<Record>, RpcError> {
    let Some(mut record) = read(secrets)? else {
        return Ok(None);
    };
    let Some(grant) = record.grant.clone().filter(|g| oauth::due(g, now_ms)) else {
        return Ok(Some(record));
    };
    let client = record
        .client_id
        .clone()
        .unwrap_or_else(|| oauth::CLIENT_ID.into());
    match oauth::refresh(http, &client, &grant, now_ms) {
        Ok(fresh) => {
            record.grant = Some(fresh);
            save(secrets, &record)?;
            Ok(Some(record))
        }
        Err(e) if e.kind == ErrorKind::Auth => {
            secrets.remove_private(FILE)?;
            errors.push(format!(
                "Linear refused to renew {}'s sign-in; edits go as the connection until they sign in again",
                record.viewer.name
            ));
            Ok(None)
        }
        // Not reachable now: try again next pass, as the connection.
        Err(e) => {
            errors.push(format!("renewing the Linear sign-in: {e}"));
            Ok(None)
        }
    }
}

/// Sign out: forget the sign-in here, then ask Linear to forget it.
pub fn sign_out(secrets: &Secrets, http: &dyn Http) -> Result<SignInView, RpcError> {
    let was = read(secrets)?;
    secrets.remove_private(FILE)?;
    secrets.remove_private(PENDING)?;
    if let Some(grant) = was.as_ref().and_then(|r| r.grant.as_ref()) {
        let _ = oauth::revoke(http, grant);
    }
    Ok(view(None))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SignInParams {
    /// A Linear personal API key. Left out, an OAuth sign-in starts.
    key: Option<String>,
    /// OAuth: your own Linear app's client id (Dispatch's by default).
    client_id: Option<String>,
    /// OAuth: the redirect address registered with that app.
    redirect_uri: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FinishParams {
    /// The whole address the browser landed on after you approved.
    url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(method(
        "linear.signIn",
        "Sign in to Linear as yourself, so your board edits show in Linear as yours.\n\n\
         With --key, a personal API key. Without, an OAuth sign-in starts: open the address \
         it gives, approve, and pass the address the browser lands on to `linear signInFinish`. \
         The token stays in this core's private state; no answer shows it.",
        move |ctx: &Ctx<'_>, p: SignInParams| {
            let secrets = b.links.secrets();
            let now = kernel::now_ms();
            if let Some(key) = p.key {
                if key.trim().is_empty() || key.contains(char::is_whitespace) {
                    return Err(RpcError::invalid_params("a key is one word"));
                }
                let linear = Linear::new(Network::default(), &key, "");
                return sign_in_key(&secrets, &linear, &key, &principal(ctx), now);
            }
            let mut random = [0u8; 64];
            getrandom::fill(&mut random)
                .map_err(|e| RpcError::internal(format!("randomness: {e}")))?;
            start(
                &secrets,
                &random,
                p.client_id.as_deref().unwrap_or(oauth::CLIENT_ID),
                p.redirect_uri.as_deref().unwrap_or(oauth::REDIRECT),
                now,
            )
        },
    ));
    let b = board.clone();
    table.add(
        method(
            "linear.signInFinish",
            "Finish a Linear OAuth sign-in with the address the browser landed on.",
            move |ctx: &Ctx<'_>, p: FinishParams| {
                finish(
                    &b.links.secrets(),
                    &Network::default(),
                    &p.url,
                    &principal(ctx),
                    kernel::now_ms(),
                )
            },
        )
        .positional(&["url"]),
    );
    let b = board.clone();
    table.add(method(
        "linear.signOut",
        "Sign out of Linear here: forget your token and ask Linear to revoke it.",
        move |_ctx: &Ctx<'_>, _p: NoParams| sign_out(&b.links.secrets(), &Network::default()),
    ));
    let b = board.clone();
    table.add(method(
        "linear.whoami",
        "Who you are signed in to Linear as, if anyone. Never shows the token.",
        move |_ctx: &Ctx<'_>, _p: NoParams| Ok(view(read(&b.links.secrets())?.as_ref())),
    ));
}
