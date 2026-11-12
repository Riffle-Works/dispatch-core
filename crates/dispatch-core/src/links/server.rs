//! Machines that are Dispatch servers: how one is stored, where its device
//! token is kept, and proving which key device a connection holds.

use kernel::rpc::RpcError;
use keys::device::DeviceKeys;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::pipe::Pipe;

/// How a machine is reached, as the machines table's `command` column
/// holds it: a program's words, or `{"server": url}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reach {
    Command(Vec<String>),
    Server { server: String },
}

impl Reach {
    pub fn parse(stored: &str) -> Option<Reach> {
        serde_json::from_str(stored).ok()
    }
}

/// The name of the file a server's device token is kept in:
/// `server-<host>.token`, the host (and port) in safe characters only.
pub fn token_name(server: &str) -> Result<String, RpcError> {
    let rest = server
        .strip_prefix("https://")
        .or_else(|| server.strip_prefix("http://"))
        .ok_or_else(|| RpcError::invalid_params(format!("`{server}` is not an http(s) address")))?;
    let host: String = rest
        .split('/')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if host.is_empty() || host.starts_with('.') || host.len() > 255 {
        return Err(RpcError::invalid_params(format!(
            "`{server}` names no host"
        )));
    }
    Ok(format!("server-{host}.token"))
}

/// What `link.prove` sends for a `link.challenge` answer: this device's key
/// id and its signature over the nonce, the connection's account device and
/// its team, exactly as the server builds them.
pub fn proof(challenge: &Value, me: &DeviceKeys) -> Result<Value, RpcError> {
    let field = |name: &str| {
        challenge[name]
            .as_str()
            .ok_or_else(|| RpcError::internal(format!("the challenge has no `{name}`")))
    };
    let message = keys::message(
        "dispatch-server/prove-device/v1",
        &[
            field("nonce")?.as_bytes(),
            field("accountDevice")?.as_bytes(),
            field("team")?.as_bytes(),
        ],
    );
    Ok(json!({ "device": me.id(), "sig": me.sign(&message) }))
}

/// Prove to the server at the other end of `pipe` that this connection
/// holds `me`. Refused until `me` is on the team's device list.
pub async fn prove(pipe: &mut Pipe, me: &DeviceKeys) -> Result<(), RpcError> {
    let challenge = pipe.call("link.challenge", json!({})).await?;
    pipe.call("link.prove", proof(&challenge, me)?).await?;
    Ok(())
}

/// What a server's `forbidden` answer to a sync means.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The team's hosted service is paused for payment: nothing was
    /// deleted, reads go on, and syncing is tried again slowly.
    Paused(String),
    /// The server will not take this device's changes (it was removed, or
    /// its signature does not verify): retrying would not help.
    Device(String),
}

/// Decide what a `forbidden` sync means from the team's `server.standing`.
pub fn refused(error: &RpcError, standing: &Value) -> Refused {
    if standing["state"] == "paused" {
        let why = standing["why"].as_str().unwrap_or("unpaid");
        return Refused::Paused(format!(
            "the team's hosted service is paused ({why}); nothing was deleted. An admin \
             can pay on the team's page"
        ));
    }
    Refused::Device(format!(
        "the server refused this device ({}); it no longer syncs. If it was removed from \
         the team, ask a member to invite it again",
        error.message
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_is_a_program_or_a_server() {
        assert_eq!(
            Reach::parse(r#"["ssh","-T","box"]"#),
            Some(Reach::Command(vec![
                "ssh".into(),
                "-T".into(),
                "box".into()
            ]))
        );
        let server = Reach::parse(r#"{"server":"https://app.dispatch.foo"}"#);
        assert_eq!(
            server,
            Some(Reach::Server {
                server: "https://app.dispatch.foo".into()
            })
        );
        assert_eq!(
            serde_json::to_string(&server.unwrap()).unwrap(),
            r#"{"server":"https://app.dispatch.foo"}"#
        );
    }

    #[test]
    fn the_token_file_is_named_for_the_host_alone() {
        assert_eq!(
            token_name("https://App.Dispatch.foo/x/y").unwrap(),
            "server-app.dispatch.foo.token"
        );
        assert_eq!(
            token_name("http://127.0.0.1:8787").unwrap(),
            "server-127.0.0.1_8787.token"
        );
        assert!(token_name("https://../../etc").is_err());
        assert!(token_name("https:///x").is_err());
        assert!(token_name("ftp://box").is_err());
    }

    #[test]
    fn the_proof_signs_what_the_server_checks() {
        let me = DeviceKeys::generate();
        let challenge = json!({ "nonce": "n1", "accountDevice": "dev_a", "team": "team_1",
                                "expiresMs": 0 });
        let proof = proof(&challenge, &me).unwrap();
        assert_eq!(proof["device"], me.id());
        let signed = keys::message(
            "dispatch-server/prove-device/v1",
            &[b"n1".as_slice(), b"dev_a", b"team_1"],
        );
        me.public("me")
            .verify(&signed, proof["sig"].as_str().unwrap())
            .unwrap();
        let other = keys::message(
            "dispatch-server/prove-device/v1",
            &[b"n1".as_slice(), b"dev_b", b"team_1"],
        );
        assert!(
            me.public("me")
                .verify(&other, proof["sig"].as_str().unwrap())
                .is_err()
        );
        assert!(super::proof(&json!({}), &me).is_err());
    }

    #[test]
    fn a_paused_team_is_tried_again_and_a_refused_device_is_not() {
        let err = RpcError::new(
            kernel::rpc::ErrorKind::Forbidden,
            "that device is not on the team's device list",
        );
        let paused = json!({ "state": "paused", "members": 3, "seats": 2,
                             "why": "a payment failed" });
        match refused(&err, &paused) {
            Refused::Paused(why) => assert!(why.contains("a payment failed"), "{why}"),
            other @ Refused::Device(_) => panic!("{other:?}"),
        }
        for standing in [
            json!({ "state": "ok" }),
            json!({ "state": "selfHosted" }),
            json!(null),
        ] {
            match refused(&err, &standing) {
                Refused::Device(why) => assert!(why.contains("not on the team's device list")),
                other @ Refused::Paused(_) => panic!("{other:?}"),
            }
        }
    }
}
