//! Words that reach a command line or a path: an SSH host, a git URL, and a
//! name used as one folder. Each is refused before any program sees it.

use kernel::rpc::RpcError;

/// A name that is one folder: no separators, no `..`, no leading `.` or `-`.
pub fn safe_component(what: &str, name: &str) -> Result<(), RpcError> {
    let bad = name.is_empty()
        || name.contains(['/', '\\'])
        || name.contains("..")
        || name.starts_with(['.', '-'])
        || name.chars().any(char::is_control);
    if bad {
        return Err(RpcError::invalid_params(format!(
            "`{name}` is not a {what} name: one folder, with no `/`, `\\` or `..`, not starting with `.` or `-`"
        )));
    }
    Ok(())
}

/// An SSH host or `user@host`: letters, digits and `._%:-` only, an IPv6
/// address in `[..]`, never starting with `-`, so `ssh` reads no option.
pub fn host(host: &str) -> Result<(), RpcError> {
    let word = |w: &str, extra: &[char]| {
        !w.is_empty()
            && !w.starts_with('-')
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._%-".contains(c) || extra.contains(&c))
    };
    let (user, at) = match host.split_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, host),
    };
    let named = match at.strip_prefix('[').and_then(|a| a.strip_suffix(']')) {
        Some(v6) => word(v6, &[':']),
        None => word(at, &[':']),
    };
    if !named || user.is_some_and(|u| !word(u, &[])) {
        return Err(RpcError::invalid_params(format!(
            "`{host}` is not an SSH host"
        )));
    }
    Ok(())
}

/// A Dispatch server's address: http(s), with no quotes, backslash,
/// whitespace or control characters, so it is one safe shell word.
pub fn server_url(url: &str) -> Result<(), RpcError> {
    let scheme = url.starts_with("https://") || url.starts_with("http://");
    let bad = url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "'\"`\\".contains(c));
    if !scheme || bad {
        return Err(RpcError::invalid_params(format!(
            "`{url}` is not a server address"
        )));
    }
    Ok(())
}

/// A repo `git clone` may fetch for a cloud machine: `https://`, `ssh://`,
/// the scp form `user@host:path`, or `http://` to a host that is not this
/// machine or its network. Never a local path, `file://`, or a helper
/// transport (`ext::`, `fd::`, …), and never a word git reads as an option.
pub fn url(url: &str) -> Result<(), RpcError> {
    let refuse = || {
        RpcError::invalid_params(format!("`{}` is not a repo to clone", redact(url)))
            .hint("Use its https://, ssh:// or git@host:path address.")
    };
    if url.is_empty()
        || url.starts_with('-')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(refuse());
    }
    let ok = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("ssh://"))
    {
        host(&authority(rest)).is_ok()
    } else if let Some(rest) = url.strip_prefix("http://") {
        let at = authority(rest);
        host(&at).is_ok() && !local(&at)
    } else if url.contains("://") || url.contains("::") {
        false
    } else {
        // The scp form: user@host:path, with a path that is not empty.
        match url.split_once(':') {
            Some((who, path)) => who.contains('@') && host(who).is_ok() && !path.is_empty(),
            None => false,
        }
    };
    if ok { Ok(()) } else { Err(refuse()) }
}

/// The host part of `rest` (what follows `scheme://`), without any userinfo.
fn authority(rest: &str) -> String {
    let at = rest.split(['/', '?', '#']).next().unwrap_or_default();
    at.rsplit_once('@').map_or(at, |(_, h)| h).to_owned()
}

/// Whether a host is this machine or a private network's.
fn local(authority: &str) -> bool {
    let name = authority
        .strip_prefix('[')
        .and_then(|a| a.split_once(']'))
        .map_or_else(
            || authority.split(':').next().unwrap_or_default(),
            |(v6, _)| v6,
        )
        .to_ascii_lowercase();
    let tld = name.rsplit_once('.').map(|(_, t)| t);
    if name == "localhost" || matches!(tld, Some("localhost" | "local")) {
        return true;
    }
    match name.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

/// `url` without a password or token: `https://user:tok@host/x` is sent as
/// `https://host/x`; `ssh://` keeps its user, never a password.
pub fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, path) = rest.split_at(end);
    let Some((info, host)) = auth.rsplit_once('@') else {
        return url.to_owned();
    };
    if scheme == "ssh" {
        let user = info.split(':').next().unwrap_or_default();
        return format!("{scheme}://{user}@{host}{path}");
    }
    format!("{scheme}://{host}{path}")
}

/// `text` with every `scheme://userinfo@` shown as `scheme://***@`, for
/// errors, records and logs.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                c == '/' || c == '?' || c == '#' || c.is_whitespace() || c == '\'' || c == '"'
            })
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_safe_folder() {
        for ok in ["cloud", "box-1", "my_app", "app.v2"] {
            assert!(safe_component("machine", ok).is_ok(), "{ok}");
        }
        for bad in ["", "a/b", "a\\b", "..", "x..y", ".hidden", "-rf", "a\nb"] {
            assert!(safe_component("machine", bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_host_is_only_host_characters_with_an_optional_user() {
        for ok in [
            "box",
            "me@box.lan",
            "me@10.0.0.2:22",
            "me@[fe80::1%en0]",
            "build-1",
        ] {
            assert!(host(ok).is_ok(), "{ok}");
        }
        for bad in [
            "box;rm", "me@-x", "-me@box", "me@b$x", "a@b@c", "[::1", "me@", "box/x", "b'x",
        ] {
            assert!(host(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_server_address_is_http_and_one_safe_word() {
        assert!(server_url("https://team.dispatch.foo").is_ok());
        assert!(server_url("http://127.0.0.1:9/x?a=b&c").is_ok());
        for bad in [
            "ftp://x",
            "https://x'; rm",
            "https://a b",
            "https://x\"y",
            "https://x`y`",
            "team.dispatch.foo",
        ] {
            assert!(server_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_host_or_url_never_reads_as_an_option() {
        assert!(host("me@box").is_ok());
        for bad in ["-oProxyCommand=x", "", "a b"] {
            assert!(host(bad).is_err(), "{bad:?}");
        }
        assert!(url("https://github.com/a/b").is_ok());
        assert!(url("--upload-pack=touch /tmp/x").is_err());
    }

    #[test]
    fn a_clone_fetches_only_from_a_remote_host() {
        for ok in [
            "https://github.com/a/b.git",
            "ssh://git@github.com/a/b.git",
            "git@github.com:a/b.git",
            "http://git.example.com/a/b",
            "https://user:tok@github.com/a/b",
        ] {
            assert!(url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "file:///srv/b.git",
            "/srv/b.git",
            "../b",
            "b.git",
            "ext::sh -c touch% /tmp/x",
            "fd::3",
            "git://github.com/a/b",
            "http://localhost/a",
            "http://127.0.0.1:9/a",
            "http://192.168.1.4/a",
            "http://[::1]/a",
            "github.com:a/b",
            "git@github.com:",
        ] {
            assert!(url(bad).is_err(), "{bad:?}");
        }
        let err = url("file://me:secret@x/y").unwrap_err();
        assert!(!err.message.contains("secret"), "{}", err.message);
    }

    #[test]
    fn a_token_in_a_url_is_never_sent_nor_shown() {
        assert_eq!(
            strip_userinfo("https://me:ghp_x@github.com/a/b"),
            "https://github.com/a/b"
        );
        assert_eq!(
            strip_userinfo("https://ghp_x@github.com/a/b?x=1"),
            "https://github.com/a/b?x=1"
        );
        assert_eq!(strip_userinfo("ssh://git:pw@host/a"), "ssh://git@host/a");
        assert_eq!(strip_userinfo("git@github.com:a/b"), "git@github.com:a/b");
        assert_eq!(
            strip_userinfo("https://github.com/a/b"),
            "https://github.com/a/b"
        );
        assert_eq!(
            redact("fatal: could not read from 'https://me:ghp_x@github.com/a/b': no"),
            "fatal: could not read from 'https://***@github.com/a/b': no"
        );
        assert_eq!(redact("https://github.com/a@b"), "https://github.com/a@b");
    }
}
