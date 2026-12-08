//! What webhooks decide, as values: which events a hook wants, the
//! signature on a delivery, and when a failed one is tried again.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

/// The most times one delivery is tried.
pub const MAX_ATTEMPTS: u32 = 8;
/// The wait before the first retry; each one after doubles it.
pub const FIRST_RETRY_MS: i64 = 30_000;
/// The longest wait between tries.
pub const MAX_RETRY_MS: i64 = 60 * 60 * 1000;

/// Whether a hook that asked for `patterns` wants an event of `kind`:
/// `task.fields` exactly, `task.*` for a family, `*` for every event.
pub fn wants(patterns: &[String], kind: &str) -> bool {
    patterns.iter().any(|p| {
        p == "*"
            || p == kind
            || p.strip_suffix('*')
                .is_some_and(|prefix| prefix.ends_with('.') && kind.starts_with(prefix))
    })
}

/// A pattern a hook may ask for: `*`, a family `name.*`, or an event name.
pub fn check_pattern(p: &str) -> Result<(), String> {
    let name = p.strip_suffix(".*").unwrap_or(p);
    let ok = p == "*"
        || (!name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_'));
    if ok {
        Ok(())
    } else {
        Err(format!("`{p}` is not an event name or `family.*`"))
    }
}

/// HMAC-SHA256 of `message` under `key`, in lowercase hex.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    outer.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// The `X-Dispatch-Signature` of a delivery: `sha256=` and the HMAC of
/// `<timestamp>.<body>`, so a receiver can refuse a replayed old one.
pub fn signature(secret: &str, timestamp_ms: i64, body: &str) -> String {
    let signed = format!("{timestamp_ms}.{body}");
    format!(
        "sha256={}",
        hmac_sha256(secret.as_bytes(), signed.as_bytes())
    )
}

/// When to try a delivery again after its `attempts`-th try failed at
/// `now`; `None` once it has had all its tries.
pub fn retry_at(attempts: u32, now: i64) -> Option<i64> {
    if attempts >= MAX_ATTEMPTS {
        return None;
    }
    let wait = FIRST_RETRY_MS
        .saturating_mul(1_i64 << attempts.saturating_sub(1).min(20))
        .min(MAX_RETRY_MS);
    Some(now + wait)
}

/// A URL a hook may post to: http or https, with a host.
pub fn check_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("a webhook posts to an http or https URL")?;
    if rest.is_empty() || rest.starts_with('/') || url.chars().any(char::is_whitespace) {
        return Err("a webhook's URL names a host and has no spaces".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err("a webhook's URL carries no user or password".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_the_rfc_4231_vector() {
        // RFC 4231, test case 2.
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let long_key = [0xaa_u8; 131];
        // RFC 4231, test case 6: a key longer than the block.
        assert_eq!(
            hmac_sha256(
                &long_key,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn a_signature_covers_the_timestamp_and_body() {
        let a = signature("s", 1, "{}");
        assert!(a.starts_with("sha256="));
        assert_ne!(a, signature("s", 2, "{}"));
        assert_ne!(a, signature("t", 1, "{}"));
    }

    #[test]
    fn hooks_want_names_families_or_everything() {
        let p = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(wants(&p(&["task.*"]), "task.fields"));
        assert!(!wants(&p(&["task.*"]), "taskx.fields"));
        assert!(wants(&p(&["task.removed"]), "task.removed"));
        assert!(!wants(&p(&["task.removed"]), "task.fields"));
        assert!(wants(&p(&["*"]), "anything"));
        assert!(check_pattern("task.*").is_ok());
        assert!(check_pattern("a b").is_err());
        assert!(check_pattern(".*").is_err());
    }

    #[test]
    fn retries_back_off_and_stop() {
        assert_eq!(retry_at(1, 0), Some(FIRST_RETRY_MS));
        assert_eq!(retry_at(2, 0), Some(2 * FIRST_RETRY_MS));
        assert_eq!(retry_at(7, 0), Some(64 * FIRST_RETRY_MS));
        assert_eq!(retry_at(MAX_ATTEMPTS, 0), None);
    }

    #[test]
    fn only_web_urls_take_hooks() {
        assert!(check_url("https://example.com/hook").is_ok());
        for bad in [
            "ftp://x",
            "https://",
            "file:///etc",
            "https://a b",
            "https://u:p@x/h",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}
