//! Machines that are Dispatch servers: how one is stored, and where its
//! device token is kept.

use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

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
}
