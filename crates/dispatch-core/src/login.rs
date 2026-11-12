//! `dispatch-core server login <url>`: sign this core in to a Dispatch
//! server with a code its person approves on the website, and keep the
//! device token as a `0600` file in the core's private state. The token is a
//! bearer secret: it never goes through the API, the database or the log.

use std::time::Duration;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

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

/// Ask for a code, show it, and wait for the person to approve it.
pub fn run(server: &str, client: &str, out: Output) -> Result<(), RpcError> {
    let server = server.trim_end_matches('/');
    crate::links::server::token_name(server)?;
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let code = post(
        &agent,
        server,
        "/api/device/code",
        &json!({ "client": client }),
    )?;
    let user_code = code["userCode"].as_str().unwrap_or_default();
    let uri = code["verificationUri"].as_str().unwrap_or_default();
    let instruction =
        format!("To sign this core in, open {uri}?code={user_code} and approve code {user_code}.");
    // With --json, stdout carries only the result.
    if out.json {
        eprintln!("{instruction}");
    } else {
        println!("{instruction}");
    }
    let interval = Duration::from_secs(code["interval"].as_u64().unwrap_or(2).max(1));
    let ask = json!({ "deviceCode": code["deviceCode"] });
    loop {
        std::thread::sleep(interval);
        match poll(&post(&agent, server, "/api/device/token", &ask)?) {
            Poll::Pending => {}
            Poll::Ok {
                token,
                team,
                device,
            } => {
                let paths = Paths::from_env()?;
                Secrets::new(paths.dir.join("keys")).put_server_token(server, &token)?;
                out.text(
                    &format!(
                        "Signed in to team {team}. Link to it with \
                         `dispatch-core machine add <name> --server {server}`."
                    ),
                    &json!({ "server": server, "team": team, "device": device }),
                );
                return Ok(());
            }
            Poll::Denied => return Err(RpcError::new(ErrorKind::Forbidden, "the code was denied")),
            Poll::Expired => {
                return Err(RpcError::new(ErrorKind::Unavailable, "the code expired")
                    .hint(format!("Run `dispatch-core server login {server}` again.")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
