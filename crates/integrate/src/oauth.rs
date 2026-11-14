//! Signing a person in to Linear with OAuth 2.0 and PKCE, so the edits
//! the sync makes for them show as theirs.
//!
//! Linear offers the authorization-code grant with PKCE (a public client
//! needs no secret) and no device flow. The person opens the consent URL;
//! Linear sends the browser to the redirect address with `code` and
//! `state`; the core's loopback listener catches that address (or the
//! person hands it back) and the code is exchanged here. Access tokens expire (a day); Linear rotates the refresh token on
//! every refresh, so the new pair replaces the old before it is used.
//! `actor=app` is never asked for: the token acts as the person.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::http::{Http, Request};
use crate::tracker::{ErrorKind, Result, TrackerError};

pub const AUTHORIZE: &str = "https://linear.app/oauth/authorize";
pub const TOKEN: &str = "https://api.linear.app/oauth/token";
pub const REVOKE: &str = "https://api.linear.app/oauth/revoke";
/// The public Dispatch app's client id, registered with [`REDIRECT`].
pub const CLIENT_ID: &str = "796cca6c4836cceedddb5200c7bfd9a9";
pub const REDIRECT: &str = "http://127.0.0.1:47823/linear/callback";
/// What Linear grants when it gives no lifetime: a day, less a second.
const DEFAULT_LIFETIME_SEC: i64 = 86_399;
/// Refresh this long before the access token runs out.
pub const REFRESH_EARLY_MS: i64 = 5 * 60 * 1000;

/// A started sign-in, kept until the code comes back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub state: String,
    pub verifier: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub expires_at_ms: i64,
}

/// Tokens Linear granted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
    pub scope: String,
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A PKCE verifier and state from 64 random bytes (32 each), and the
/// verifier's S256 challenge.
pub fn start(
    random: &[u8; 64],
    client_id: &str,
    redirect_uri: &str,
    now_ms: i64,
) -> (Pending, String) {
    let verifier = b64(&random[..32]);
    let state = b64(&random[32..]);
    let challenge = b64(&Sha256::digest(verifier.as_bytes()));
    let url = format!(
        "{AUTHORIZE}?client_id={}&redirect_uri={}&response_type=code&scope=read%2Cwrite&state={state}&code_challenge={challenge}&code_challenge_method=S256",
        encode(client_id),
        encode(redirect_uri),
    );
    let pending = Pending {
        state,
        verifier,
        client_id: client_id.to_owned(),
        redirect_uri: redirect_uri.to_owned(),
        expires_at_ms: now_ms + 10 * 60 * 1000,
    };
    (pending, url)
}

/// Percent-encode everything but the unreserved characters.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..=i + 2]).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The `code` and `state` from the address Linear sent the browser to.
/// An `error` there is the refusal Linear gave.
pub fn callback(url: &str) -> std::result::Result<(String, String), String> {
    let query = url.split_once('?').map_or(url, |(_, q)| q);
    let query = query.split('#').next().unwrap_or("");
    let mut code = None;
    let mut state = None;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "code" => code = Some(decode(v)),
            "state" => state = Some(decode(v)),
            "error" => return Err(format!("Linear refused the sign-in: {}", decode(v))),
            _ => {}
        }
    }
    match (code, state) {
        (Some(c), Some(s)) if !c.is_empty() && !s.is_empty() => Ok((c, s)),
        _ => Err(
            "the address has no `code` and `state`; paste the whole address the browser landed on"
                .into(),
        ),
    }
}

/// One query parameter of an address, decoded.
pub fn query_value(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next().unwrap_or("");
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == name).then(|| decode(v))
    })
}

/// The path a loopback redirect lands on.
pub const CALLBACK_PATH: &str = "/linear/callback";

/// The port of a redirect this machine can listen for itself:
/// `http://127.0.0.1:<port>/linear/callback`, and nothing else.
pub fn loopback_port(redirect: &str) -> Option<u16> {
    let rest = redirect.strip_prefix("http://127.0.0.1:")?;
    let (port, path) = rest.split_once('/')?;
    (format!("/{path}") == CALLBACK_PATH)
        .then(|| port.parse().ok())
        .flatten()
        .filter(|p| *p != 0)
}

/// Compare two secrets without stopping at the first difference.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn post(http: &dyn Http, url: &str, body: String) -> Result<Value> {
    let answer = http.send(&Request {
        method: "POST",
        url: url.into(),
        headers: vec![(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        )],
        body: Some(body),
    })?;
    let parsed: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    match answer.status {
        200..=299 => Ok(parsed),
        429 => Err(TrackerError::new(
            ErrorKind::RateLimit {
                retry_after_ms: None,
            },
            "Linear rate limit",
        )),
        400..=499 => Err(TrackerError::new(
            ErrorKind::Auth,
            format!(
                "Linear refused: {}",
                parsed["error"].as_str().unwrap_or("the grant")
            ),
        )),
        s => Err(TrackerError::new(
            ErrorKind::Api,
            format!("Linear answered HTTP {s}"),
        )),
    }
}

fn grant(answer: &Value, now_ms: i64) -> Result<Grant> {
    let access = answer["access_token"].as_str().unwrap_or("");
    let refresh = answer["refresh_token"].as_str().unwrap_or("");
    if access.is_empty() || refresh.is_empty() {
        return Err(TrackerError::new(
            ErrorKind::Api,
            "Linear gave no access and refresh token",
        ));
    }
    let lifetime = answer["expires_in"]
        .as_i64()
        .unwrap_or(DEFAULT_LIFETIME_SEC);
    Ok(Grant {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        expires_at_ms: now_ms + lifetime * 1000,
        scope: answer["scope"].as_str().unwrap_or("").to_owned(),
    })
}

/// Exchange the code for tokens.
pub fn exchange(http: &dyn Http, pending: &Pending, code: &str, now_ms: i64) -> Result<Grant> {
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &pending.redirect_uri),
        ("client_id", &pending.client_id),
        ("code_verifier", &pending.verifier),
    ]);
    grant(&post(http, TOKEN, body)?, now_ms)
}

/// Whether a grant is due a refresh at `now`.
pub fn due(grant: &Grant, now_ms: i64) -> bool {
    grant.expires_at_ms - REFRESH_EARLY_MS <= now_ms
}

/// Trade the refresh token for a new pair.
pub fn refresh(http: &dyn Http, client_id: &str, grant_was: &Grant, now_ms: i64) -> Result<Grant> {
    let body = form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &grant_was.refresh_token),
        ("client_id", client_id),
    ]);
    grant(&post(http, TOKEN, body)?, now_ms)
}

/// Ask Linear to forget a grant. Best effort: the caller has already
/// forgotten it.
pub fn revoke(http: &dyn Http, grant: &Grant) -> Result<()> {
    let body = form(&[
        ("token", &grant.refresh_token),
        ("token_type_hint", "refresh_token"),
    ]);
    post(http, REVOKE, body).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Canned;

    #[test]
    fn the_consent_url_carries_an_s256_challenge_of_the_verifier_and_asks_for_no_app_actor() {
        let (pending, url) = start(&[7u8; 64], CLIENT_ID, REDIRECT, 0);
        let challenge = b64(&Sha256::digest(pending.verifier.as_bytes()));
        assert!(url.starts_with(AUTHORIZE));
        assert!(url.contains(&format!("code_challenge={challenge}")));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("state={}", pending.state)));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A47823%2Flinear%2Fcallback"));
        assert!(!url.contains("actor="), "the token acts as the person");
        assert_eq!(pending.expires_at_ms, 600_000);
    }

    #[test]
    fn a_pasted_address_gives_its_code_and_state_and_a_refusal_says_so() {
        let (code, state) =
            callback("http://127.0.0.1:47823/linear/callback?code=abc%2B1&state=s-1").unwrap();
        assert_eq!((code.as_str(), state.as_str()), ("abc+1", "s-1"));
        assert!(
            callback("http://x/?error=access_denied")
                .unwrap_err()
                .contains("access_denied")
        );
        assert!(callback("http://x/?code=only").is_err());
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
        assert_eq!(
            query_value("/linear/callback?code=c&state=a%2Bb", "state").as_deref(),
            Some("a+b")
        );
        assert_eq!(query_value("/linear/callback", "state"), None);
    }

    #[test]
    fn only_the_loopback_callback_is_listened_for() {
        assert_eq!(loopback_port(REDIRECT), Some(47823));
        assert_eq!(
            loopback_port("http://localhost:47823/linear/callback"),
            None
        );
        assert_eq!(loopback_port("http://127.0.0.1:47823/other"), None);
        assert_eq!(loopback_port("https://example.com/linear/callback"), None);
        assert_eq!(loopback_port("http://127.0.0.1:0/linear/callback"), None);
    }

    #[test]
    fn the_code_is_exchanged_with_the_verifier_and_a_refresh_rotates_the_pair() {
        let (pending, _) = start(&[1u8; 64], "client", REDIRECT, 0);
        let http = Canned::new([
            (
                200,
                r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600,"scope":"read,write"}"#,
            ),
            (200, r#"{"access_token":"a2","refresh_token":"r2"}"#),
            (400, r#"{"error":"invalid_grant"}"#),
        ]);
        let g = exchange(&http, &pending, "the-code", 1_000).unwrap();
        assert_eq!(g.expires_at_ms, 3_601_000);
        let sent = http.sent.borrow()[0].body.clone().unwrap();
        assert!(sent.contains("grant_type=authorization_code"));
        assert!(sent.contains(&format!("code_verifier={}", pending.verifier)));
        assert!(due(&g, 3_601_000 - REFRESH_EARLY_MS));
        assert!(!due(&g, 0));
        let g2 = refresh(&http, "client", &g, 5_000).unwrap();
        assert_eq!(
            (g2.access_token.as_str(), g2.refresh_token.as_str()),
            ("a2", "r2")
        );
        assert!(
            http.sent.borrow()[1]
                .body
                .as_ref()
                .unwrap()
                .contains("refresh_token=r1")
        );
        let refused = refresh(&http, "client", &g2, 6_000).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Auth);
    }
}
