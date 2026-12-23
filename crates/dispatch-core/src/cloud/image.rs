//! The Docker image a release publishes for cloud machines, and whether
//! Railway will be able to pull it: asked of the registry the way Railway
//! asks, with no sign-in, before anything is made in the person's account.

use std::time::Duration;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::Value;

const REGISTRY: &str = "https://ghcr.io";
/// Registry names are lowercase, whatever the GitHub owner's name looks like.
const REPOSITORY: &str = "riffle-works/dispatch-core-cloud";
const MANIFESTS: &str = "application/vnd.oci.image.index.v1+json, \
    application/vnd.oci.image.manifest.v1+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.docker.distribution.manifest.v2+json";

/// The image for a core of `version`.
pub fn name(version: &str) -> String {
    format!("ghcr.io/{REPOSITORY}:v{version}")
}

/// Refuses when the registry says this version's image is missing or
/// private. A registry that can't be reached refuses nothing: Railway may
/// still reach it.
pub fn ready(version: &str) -> Result<(), RpcError> {
    match crate::links::blocking(|| ask(REGISTRY, version)) {
        Some(status) if refused(status) => Err(RpcError::new(
            ErrorKind::Unavailable,
            format!(
                "Railway can't download {}: it is not published for this version",
                name(version)
            ),
        )
        .hint("Nothing was made in Railway. Update Dispatch and try again.")),
        _ => Ok(()),
    }
}

/// What a registry answers for an image that is missing or needs a sign-in.
fn refused(status: u16) -> bool {
    matches!(status, 401 | 403 | 404)
}

/// The registry's last answer on the way to the image's manifest: the
/// anonymous token's, when it gives none. `None` when it didn't answer.
fn ask(registry: &str, version: &str) -> Option<u16> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut token = agent
        .get(format!(
            "{registry}/token?service=ghcr.io&scope=repository:{REPOSITORY}:pull"
        ))
        .call()
        .ok()?;
    if !token.status().is_success() {
        return Some(token.status().as_u16());
    }
    let said: Value = serde_json::from_str(&token.body_mut().read_to_string().ok()?).ok()?;
    let manifest = agent
        .get(format!("{registry}/v2/{REPOSITORY}/manifests/v{version}"))
        .header(
            "Authorization",
            format!("Bearer {}", said["token"].as_str()?),
        )
        .header("Accept", MANIFESTS)
        .call()
        .ok()?;
    Some(manifest.status().as_u16())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    use super::{ask, name, refused};

    /// A registry that gives each request the next answer, and returns the
    /// request lines and sign-ins it saw.
    fn registry(answers: Vec<(u16, &'static str)>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                for line in lines.map(Result::unwrap).take_while(|l| !l.is_empty()) {
                    if line.starts_with("GET") || line.to_lowercase().starts_with("authorization") {
                        seen.push(line);
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (url, seen)
    }

    #[test]
    fn the_image_is_the_orgs_in_lowercase_at_the_releases_tag() {
        assert_eq!(
            name("1.2.3"),
            "ghcr.io/riffle-works/dispatch-core-cloud:v1.2.3"
        );
    }

    #[test]
    fn a_public_image_is_asked_for_with_the_anonymous_token() {
        let (url, seen) = registry(vec![(200, r#"{"token":"anon"}"#), (200, "{}")]);
        assert_eq!(ask(&url, "1.2.3"), Some(200));
        let seen = seen.join().unwrap();
        assert!(seen[0].contains("scope=repository:riffle-works/dispatch-core-cloud:pull"));
        assert!(seen[1].contains("/v2/riffle-works/dispatch-core-cloud/manifests/v1.2.3"));
        assert!(seen[2].ends_with("Bearer anon"), "{seen:?}");
    }

    #[test]
    fn a_private_or_missing_image_is_refused() {
        // Private, or never published at all: no token.
        let (url, _) = registry(vec![(403, r#"{"errors":[{"code":"DENIED"}]}"#)]);
        assert!(refused(ask(&url, "1.2.3").unwrap()));
        // Published, but not this version.
        let (url, _) = registry(vec![(200, r#"{"token":"anon"}"#), (404, "{}")]);
        assert!(refused(ask(&url, "9.9.9").unwrap()));
    }

    #[test]
    fn a_registry_that_is_down_or_busy_refuses_nothing() {
        assert_eq!(ask("http://127.0.0.1:1", "1.2.3"), None);
        for status in [429, 500, 503] {
            assert!(!refused(status));
        }
    }
}
