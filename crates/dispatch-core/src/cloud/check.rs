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

/// A URL `git clone` takes: never one it could read as an option.
pub fn url(url: &str) -> Result<(), RpcError> {
    if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
        return Err(RpcError::invalid_params(format!(
            "`{url}` is not a repo to clone"
        )));
    }
    Ok(())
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
}
