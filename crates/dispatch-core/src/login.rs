//! `dispatch-core server login <url>`: sign this core in to a Dispatch
//! server with a code its person approves on the website, and keep the
//! device token as a `0600` file in the core's private state. The token is a
//! bearer secret: it never goes through the API, the database or the log.

use std::sync::Arc;
use std::time::Duration;

use kernel::methods::{Ctx, MethodTable, Tier, method};
use kernel::rpc::{ErrorKind, RpcError};
use keys::invite::InviteSecret;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::links::Links;

use crate::output::Output;
use crate::paths::Paths;
use crate::team::store::Secrets;

/// What one poll of the token endpoint says.
#[derive(Debug, PartialEq)]
enum Poll {
    Pending,
    Ok {
        token: String,
        team: String,
        device: String,
    },
    Denied,
    Expired,
}

/// Read the token endpoint's answer.
fn poll(answer: &Value) -> Poll {
    let text = |name: &str| answer[name].as_str().unwrap_or_default().to_owned();
    match answer["status"].as_str() {
        Some("pending" | "slow_down") => Poll::Pending,
        Some("ok") if !text("token").is_empty() => Poll::Ok {
            token: text("token"),
            team: text("team"),
            device: text("device"),
        },
        Some("denied") => Poll::Denied,
        _ => Poll::Expired,
    }
}

fn unreachable(server: &str, e: &impl std::fmt::Display) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("reach {server}: {e}"))
}

/// POST `body` as JSON and read a JSON answer.
fn post(agent: &ureq::Agent, server: &str, path: &str, body: &Value) -> Result<Value, RpcError> {
    let mut res = agent
        .post(&format!("{server}{path}"))
        .send_json(body)
        .map_err(|e| unreachable(server, &e))?;
    if !res.status().is_success() {
        return Err(unreachable(
            server,
            &format!("{path} answered {}", res.status()),
        ));
    }
    res.body_mut()
        .read_json()
        .map_err(|_| unreachable(server, &"the answer was not readable"))
}

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

/// A code the person approves on the server's website.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginCode {
    /// The short code the person checks on the page.
    pub user_code: String,
    /// The page to open, with the code already in it.
    pub url: String,
    /// What `server.login.poll` asks with. Not a secret on its own: it only
    /// turns into a token once the person approves it while signed in.
    pub device_code: String,
    /// Seconds to wait between polls.
    pub interval: u64,
}

/// Ask `server` for a code to approve.
fn ask(
    agent: &ureq::Agent,
    server: &str,
    client: &str,
    invite: Option<&str>,
) -> Result<LoginCode, RpcError> {
    crate::links::server::token_name(server)?;
    let body = code_request(client, invite, server)?;
    let code = post(agent, server, "/api/device/code", &body)?;
    let text = |name: &str| code[name].as_str().unwrap_or_default().to_owned();
    let (user_code, uri, device_code) = (
        text("userCode"),
        text("verificationUri"),
        text("deviceCode"),
    );
    if user_code.is_empty() || uri.is_empty() || device_code.is_empty() {
        return Err(unreachable(server, &"the code answer was not readable"));
    }
    Ok(LoginCode {
        url: format!("{uri}?code={user_code}"),
        user_code,
        device_code,
        interval: code["interval"].as_u64().unwrap_or(2).max(1),
    })
}

/// One poll; on approval the token is kept and only the team is returned.
fn check(
    agent: &ureq::Agent,
    secrets: &Secrets,
    server: &str,
    device_code: &str,
) -> Result<Poll, RpcError> {
    let answer = poll(&post(
        agent,
        server,
        "/api/device/token",
        &json!({ "deviceCode": device_code }),
    )?);
    if let Poll::Ok { token, .. } = &answer {
        secrets.put_server_token(server, token)?;
    }
    Ok(answer)
}

/// Ask for a code, show it, and wait for the person to approve it.
pub fn run(server: &str, client: &str, out: Output) -> Result<(), RpcError> {
    let server = server.trim_end_matches('/');
    let agent = agent();
    let code = ask(&agent, server, client, None)?;
    let instruction = format!(
        "To sign this core in, open {} and approve code {}.",
        code.url, code.user_code
    );
    // With --json, stdout carries only the result.
    if out.json {
        eprintln!("{instruction}");
    } else {
        println!("{instruction}");
    }
    let paths = Paths::from_env()?;
    let secrets = Secrets::new(paths.dir.join("keys"));
    loop {
        std::thread::sleep(Duration::from_secs(code.interval));
        match check(&agent, &secrets, server, &code.device_code)? {
            Poll::Pending => {}
            Poll::Ok { team, device, .. } => {
                out.text(
                    &format!(
                        "Signed in to team {team}. Link to it with \
                         `dispatch-core machine add <name> --server {server}`."
                    ),
                    &json!({ "server": server, "team": team, "device": device }),
                );
                return Ok(());
            }
            Poll::Denied => return Err(denied()),
            Poll::Expired => {
                return Err(
                    expired().hint(format!("Run `dispatch-core server login {server}` again."))
                );
            }
        }
    }
}

fn denied() -> RpcError {
    RpcError::new(ErrorKind::Forbidden, "the code was denied")
}

fn expired() -> RpcError {
    RpcError::new(ErrorKind::Unavailable, "the code expired")
}

/// Only the person signs this core in; a session or a token never does.
fn person_only(ctx: &Ctx<'_>) -> Result<(), RpcError> {
    match ctx.caller.tier {
        Tier::Operator => Ok(()),
        _ => Err(RpcError::new(
            ErrorKind::Forbidden,
            "only you, from the app or your own terminal, sign this core in to a server",
        )),
    }
}

/// What a core sends for a code. With an invite link, the server learns
/// only the invite's id, so its website can offer to join that team; the
/// link's secret never leaves this core.
fn code_request(client: &str, invite: Option<&str>, server: &str) -> Result<Value, RpcError> {
    let Some(link) = invite else {
        return Ok(json!({ "client": client }));
    };
    let (_, home, secret) = InviteSecret::parse(link).map_err(|e| RpcError::invalid_params(e.0))?;
    if home.trim_end_matches('/') != server.trim_end_matches('/') {
        return Err(RpcError::invalid_params(format!(
            "the invite is for a team on {home}, not {server}"
        )));
    }
    Ok(json!({ "client": client, "invite": secret.id() }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StartParams {
    /// The server's address, such as `https://dispatch.foo`.
    server: String,
    /// What the website shows the device as. Default `dispatch-app`.
    client: Option<String>,
    /// A `dispatch-join:` invite link for a team on this server, when
    /// signing in to join it: the website then offers that team. Only the
    /// invite's id is sent.
    invite: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PollParams {
    server: String,
    /// The `deviceCode` from `server.login.start`.
    device_code: String,
}

/// Where a sign-in stands. The token itself never leaves the core.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Polled {
    /// `pending` until the person approves; `ok` once signed in.
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    team: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device: Option<String>,
}

pub fn register(table: &mut MethodTable, links: &Arc<Links>) {
    table.add(method(
        "server.login.start",
        "Start signing this core in to a Dispatch server: a code the person approves on its \
         website. Then `server.login.poll` until it is approved. The app's way to do what \
         `server login` does in a terminal.",
        |ctx, p: StartParams| {
            person_only(ctx)?;
            let server = p.server.trim_end_matches('/');
            ask(
                &agent(),
                server,
                p.client.as_deref().unwrap_or("dispatch-app"),
                p.invite.as_deref(),
            )
        },
    ));
    let l = links.clone();
    table.add(method(
        "server.login.poll",
        "Whether the person has approved a `server.login.start` code yet. On approval the \
         core keeps the device token (never returned) and reconnects its servers.",
        move |ctx, p: PollParams| {
            person_only(ctx)?;
            let server = p.server.trim_end_matches('/');
            match check(&agent(), &l.secrets(), server, &p.device_code)? {
                Poll::Pending => Ok(Polled {
                    status: "pending".into(),
                    team: None,
                    device: None,
                }),
                Poll::Ok { team, device, .. } => {
                    l.refresh();
                    Ok(Polled {
                        status: "ok".into(),
                        team: Some(team),
                        device: Some(device),
                    })
                }
                Poll::Denied => Err(denied()),
                Poll::Expired => Err(expired()),
            }
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_sign_in_sends_the_invite_id_never_its_secret() {
        let secret = keys::invite::InviteSecret::generate();
        let link = secret.link("tm-1", "https://team.dispatch.foo");
        let body = code_request("dispatch-app", Some(&link), "https://team.dispatch.foo").unwrap();
        assert_eq!(body["invite"], json!(secret.id()));
        assert_eq!(body["client"], json!("dispatch-app"));
        let secret_part = link.rsplit_once('#').unwrap().1;
        assert!(
            !body.to_string().contains(secret_part),
            "the secret stays here"
        );
        assert!(
            code_request("dispatch-app", Some(&link), "https://elsewhere.example").is_err(),
            "an invite for another server is refused"
        );
        assert!(code_request("dispatch-app", Some("not a link"), "https://x").is_err());
        assert_eq!(
            code_request("c", None, "https://x").unwrap(),
            json!({ "client": "c" })
        );
    }

    #[test]
    fn each_answer_of_the_token_endpoint_is_read() {
        assert_eq!(poll(&json!({ "status": "pending" })), Poll::Pending);
        assert_eq!(
            poll(&json!({ "status": "ok", "token": "t", "team": "tm", "device": "d" })),
            Poll::Ok {
                token: "t".into(),
                team: "tm".into(),
                device: "d".into()
            }
        );
        assert_eq!(poll(&json!({ "status": "ok" })), Poll::Expired, "no token");
        assert_eq!(poll(&json!({ "status": "denied" })), Poll::Denied);
        assert_eq!(poll(&json!({ "status": "expired" })), Poll::Expired);
        assert_eq!(poll(&json!({})), Poll::Expired);
    }
}
