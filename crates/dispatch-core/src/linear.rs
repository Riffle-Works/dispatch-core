//! `dispatch-core linear signIn` without a key: start the sign-in in the
//! core, open its consent address in the browser, and wait on
//! `linear.whoami` until the core's loopback listener says the browser
//! landed (or the sign-in failed, or the core gave up after 5 minutes).

use std::time::{Duration, Instant};

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::Value;

use crate::output::Output;
use crate::paths::Paths;
use crate::{lifecycle, platform};

/// Longer than the core's own wait, so the core always decides.
const MOST: Duration = Duration::from_mins(6);

pub fn sign_in(paths: &Paths, params: &Value, out: Output) -> Result<(), RpcError> {
    let mut client = lifecycle::connect_or_start(paths)?;
    let started = client.call("linear.signIn", params)?;
    let Some(url) = started["authorizeUrl"].as_str() else {
        // A key: done in one call.
        done(&started, out);
        return Ok(());
    };
    eprintln!("Sign in to Linear at:\n  {url}");
    if !platform::open_in_browser(url) {
        eprintln!("(no browser could be opened; open the address yourself)");
    }
    if let Some(next) = started["next"].as_str() {
        eprintln!("{next}");
    }
    if started["waiting"] != true {
        out.result(&started, None);
        return Ok(());
    }
    let until = Instant::now() + MOST;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_secs(1));
        let now = client.call("linear.whoami", &serde_json::json!({}))?;
        if now["waiting"] == true {
            continue;
        }
        if let Some(why) = now["failure"].as_str() {
            return Err(RpcError::new(
                ErrorKind::Unavailable,
                format!("the Linear sign-in did not finish: {why}"),
            )
            .hint("Run `dispatch-core linear signIn` again."));
        }
        done(&now, out);
        return Ok(());
    }
    Err(RpcError::new(
        ErrorKind::Unavailable,
        "the Linear sign-in is still waiting after 6 minutes",
    )
    .hint("Run `dispatch-core linear signIn` again."))
}

fn done(view: &Value, out: Output) {
    let person = &view["person"];
    let text = match person["name"].as_str() {
        Some(name) => format!(
            "Signed in to Linear as {name} ({}). Next: `dispatch-core integrate connect --project <p> --provider linear [--team ENG]`.",
            person["organizationName"].as_str().unwrap_or("")
        ),
        None => "Not signed in to Linear.".into(),
    };
    out.text(&text, view);
}
