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

/// An SSH host or `user@host`: never one `ssh` could read as an option.
pub fn host(host: &str) -> Result<(), RpcError> {
    let bad = host.is_empty()
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c.is_control());
    if bad {
        return Err(RpcError::invalid_params(format!(
            "`{host}` is not an SSH host"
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
    fn a_host_or_url_never_reads_as_an_option() {
        assert!(host("me@box").is_ok());
        for bad in ["-oProxyCommand=x", "", "a b"] {
            assert!(host(bad).is_err(), "{bad:?}");
        }
        assert!(url("https://github.com/a/b").is_ok());
        assert!(url("--upload-pack=touch /tmp/x").is_err());
    }
}
