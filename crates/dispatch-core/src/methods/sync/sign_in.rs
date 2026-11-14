//! The `linear.signIn` family of methods over [`person`]: a browser
//! sign-in that finishes by itself through the loopback listener
//! ([`Browser`]), a key, finishing by hand, signing out and `whoami`.

use std::sync::Arc;

use integrate::http::{Http, Network};
use integrate::linear::Linear;
use integrate::oauth;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;

use super::browser::{Browser, Finish};
use super::person::{SignInView, finish, sign_in_key, sign_out, start, view_now};
use crate::methods::caller::principal;
use crate::methods::task::board::Board;
use crate::team::store::Secrets;

/// Start an OAuth sign-in that finishes by itself: listen on the loopback
/// redirect at `port` for the browser's landing. When the port is taken,
/// the answer says to paste the address instead.
pub fn start_listening(
    secrets: &Arc<Secrets>,
    browser: &Browser,
    port: u16,
    started: (SignInView, String),
    http: Box<dyn Http + Send>,
    actor: &str,
) -> SignInView {
    let (mut answer, state) = started;
    let (keep, actor) = (secrets.clone(), actor.to_owned());
    let finished: Finish = Box::new(move |target: &str| {
        finish(&keep, &*http, target, &actor, kernel::now_ms())
            .map(|v| v.person.map(|p| p.name).unwrap_or_default())
            .map_err(|e| e.message)
    });
    match browser.begin(port, state, finished) {
        Ok(_) => {
            answer.waiting = true;
            answer.next = Some("Approve in the browser; the sign-in finishes by itself.".into());
        }
        Err(e) => {
            answer.next = Some(format!(
                "Port {port} is not free ({e}), so the browser cannot reach this core: approve, then run \
                 `dispatch-core linear signInFinish '<the address the browser landed on>'`."
            ));
        }
    }
    answer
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
    let browser = Arc::new(Browser::default());
    let (b, waiting) = (board.clone(), browser.clone());
    table.add(method(
        "linear.signIn",
        "Sign in to Linear as yourself: no API key needed.\n\n\
         Without --key, an OAuth sign-in starts: the CLI opens the consent address in your \
         browser (and prints it), and the sign-in finishes by itself when you approve, through \
         a listener on http://127.0.0.1:47823/linear/callback that waits up to 5 minutes. If \
         that port is taken, approve and pass the address the browser lands on to \
         `linear signInFinish`. With --key, a personal API key instead. Then \
         `integrate connect --provider linear` needs no token. The token stays in this core's \
         private state; no answer shows it.",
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
            let redirect = p.redirect_uri.as_deref().unwrap_or(oauth::REDIRECT);
            let started = start(
                &secrets,
                &random,
                p.client_id.as_deref().unwrap_or(oauth::CLIENT_ID),
                redirect,
                now,
            )?;
            let Some(port) = oauth::loopback_port(redirect) else {
                waiting.stop();
                return Ok(started.0);
            };
            Ok(start_listening(
                &secrets,
                &waiting,
                port,
                started,
                Box::new(Network::default()),
                &principal(ctx),
            ))
        },
    ));
    let (b, waiting) = (board.clone(), browser.clone());
    table.add(
        method(
            "linear.signInFinish",
            "Finish a Linear OAuth sign-in with the address the browser landed on, when the \
             sign-in could not finish by itself.",
            move |ctx: &Ctx<'_>, p: FinishParams| {
                let done = finish(
                    &b.links.secrets(),
                    &Network::default(),
                    &p.url,
                    &principal(ctx),
                    kernel::now_ms(),
                )?;
                waiting.stop();
                Ok(done)
            },
        )
        .positional(&["url"]),
    );
    let (b, waiting) = (board.clone(), browser.clone());
    table.add(method(
        "linear.signOut",
        "Sign out of Linear here: forget your token and ask Linear to revoke it.",
        move |_ctx: &Ctx<'_>, _p: NoParams| {
            waiting.stop();
            sign_out(&b.links.secrets(), &Network::default())
        },
    ));
    let b = board.clone();
    table.add(method(
        "linear.whoami",
        "Who you are signed in to Linear as, if anyone, and whether a browser sign-in is \
         still waiting. Never shows the token.",
        move |_ctx: &Ctx<'_>, _p: NoParams| view_now(&b.links.secrets(), &browser),
    ));
}
