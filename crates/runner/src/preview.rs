//! A project's preview (`preview: {command, url, ready?}` in its config):
//! the command that serves the run's worktree, where it serves, and the
//! URL that answers once it is up. `{port}` in any of them is one free port
//! the core picks, also given to the command as `$PORT`, so runs of one
//! project can each have their own. A preview is for this machine alone:
//! its URLs must be loopback, the command gets `{host}` and `$HOST` as
//! `127.0.0.1`, and one that also answers on another address is refused
//! ([`exposed`]). Parsing and planning are values in, values out;
//! [`probe`], [`wait_ready`] and [`exposed`] touch the network.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The address a preview binds to.
pub const HOST: &str = "127.0.0.1";

/// How long a preview may take to answer.
pub const READY_TIMEOUT: Duration = Duration::from_mins(3);

/// `preview` as the project's config sets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewConfig {
    /// A shell command run in the worktree.
    pub command: String,
    /// The URL it serves.
    pub url: String,
    /// A URL that answers once it is up; `url` when unset.
    pub ready: Option<String>,
}

/// Read `preview` from a parsed config: `None` when it is not set.
pub fn from_config(raw: &Value) -> Result<Option<PreviewConfig>, String> {
    let Some(p) = raw.get("preview").filter(|p| !p.is_null()) else {
        return Ok(None);
    };
    let field = |name: &str| -> Result<Option<String>, String> {
        match p.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_owned())),
            Some(_) => Err(format!("`preview.{name}` is a non-empty string")),
        }
    };
    let command = field("command")?.ok_or("`preview.command` is required")?;
    let url = field("url")?.ok_or("`preview.url` is required")?;
    let ready = field("ready")?;
    for u in std::iter::once(&url).chain(ready.as_ref()) {
        let filled = u.replace("{port}", "1").replace("{host}", HOST);
        let Some((host, _, _)) = parse_url(&filled) else {
            return Err(format!("`preview` URL `{u}` is not an http:// URL"));
        };
        if !loopback_host(&host) {
            return Err(format!(
                "`preview` URL `{u}` is not on this machine's loopback (127.0.0.1, localhost \
                 or [::1]): a preview is never served to the network"
            ));
        }
    }
    Ok(Some(PreviewConfig {
        command,
        url,
        ready,
    }))
}

/// Whether `host` (as a URL spells it) is this machine's loopback.
pub fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// One preview to start: `{port}` and `{host}` filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub command: String,
    pub url: String,
    pub ready: String,
    /// The port picked for `{port}` and `$PORT`, when one was wanted.
    pub port: Option<u16>,
}

impl Plan {
    /// What the command is told, beside its scrubbed environment: the
    /// port, and the loopback host to bind to.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![("HOST".to_owned(), HOST.to_owned())];
        if let Some(p) = self.port {
            env.push(("PORT".to_owned(), p.to_string()));
        }
        env
    }
}

/// The preview to start, asking `port` for a free port only when the
/// config uses `{port}`.
pub fn plan(cfg: &PreviewConfig, port: impl FnOnce() -> Option<u16>) -> Result<Plan, String> {
    let ready = cfg.ready.clone().unwrap_or_else(|| cfg.url.clone());
    let wants = [&cfg.command, &cfg.url, &ready]
        .iter()
        .any(|s| s.contains("{port}"));
    let port = if wants {
        Some(port().ok_or("no free port for `{port}`")?)
    } else {
        None
    };
    let fill = |s: &str| {
        let s = s.replace("{host}", HOST);
        match port {
            Some(p) => s.replace("{port}", &p.to_string()),
            None => s,
        }
    };
    Ok(Plan {
        command: fill(&cfg.command),
        url: fill(&cfg.url),
        ready: fill(&ready),
        port,
    })
}

/// This machine's addresses other than loopback that a server bound to
/// every address would answer on: the ones its routes to the outside go
/// from. Found by aiming a UDP socket at a documentation address, which
/// sends nothing.
pub fn local_addresses() -> Vec<IpAddr> {
    [
        ("0.0.0.0:0", "192.0.2.1:80"),
        ("[::]:0", "[2001:db8::1]:80"),
    ]
    .into_iter()
    .filter_map(|(bind, aim)| {
        let s = UdpSocket::bind(bind).ok()?;
        s.connect(aim).ok()?;
        Some(s.local_addr().ok()?.ip())
    })
    .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
    .collect()
}

/// The first of `addresses` on which something accepts a connection to
/// `port`: a preview that answers there is served beyond this machine.
pub fn exposed(port: u16, addresses: &[IpAddr], timeout: Duration) -> Option<SocketAddr> {
    addresses
        .iter()
        .map(|ip| SocketAddr::new(*ip, port))
        .find(|a| TcpStream::connect_timeout(a, timeout).is_ok())
}

/// A free local port, as the system hands one out now.
pub fn free_port() -> Option<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    l.local_addr().ok().map(|a| a.port())
}

/// An `http://` URL's host, port and path.
pub fn parse_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let path = if path.starts_with('?') {
        format!("/{path}")
    } else {
        path.to_owned()
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (authority, 80),
    };
    if host.is_empty() || host.contains(['@', ' ']) {
        return None;
    }
    Some((host.to_owned(), port, path))
}

/// Whether an HTTP status line says the server is up: any answer below
/// 500. A 404 still means it serves; a 502 is a proxy with nothing behind.
pub fn answered(status_line: &str) -> bool {
    let mut words = status_line.split_whitespace();
    words.next().is_some_and(|v| v.starts_with("HTTP/"))
        && words
            .next()
            .and_then(|c| c.parse::<u16>().ok())
            .is_some_and(|c| (100..500).contains(&c))
}

/// Ask `url` once; whether it answered.
pub fn probe(url: &str, timeout: Duration) -> bool {
    let Some((host, port, path)) = parse_url(url) else {
        return false;
    };
    let Some(addr) = (host.as_str(), port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    else {
        return false;
    };
    let Ok(mut s) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let ask = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    if s.write_all(ask.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 64];
    let n = s.read(&mut head).unwrap_or(0);
    answered(&String::from_utf8_lossy(&head[..n]))
}

/// Ask `url` until it answers, `alive` says the preview still runs, or
/// `timeout` passes. Why it is not up, when it is not.
pub fn wait_ready(url: &str, timeout: Duration, alive: impl Fn() -> bool) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if probe(url, Duration::from_secs(2)) {
            return Ok(());
        }
        if !alive() {
            return Err(format!("the preview exited before {url} answered"));
        }
        if started.elapsed() >= timeout {
            return Err(format!(
                "{url} did not answer within {}s",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(raw: &Value) -> Result<Option<PreviewConfig>, String> {
        from_config(&json!({ "preview": raw }))
    }

    #[test]
    fn the_config_needs_a_command_and_an_http_url() {
        assert_eq!(from_config(&json!({})), Ok(None));
        let c = cfg(&json!({ "command": "pnpm dev", "url": "http://localhost:{port}/" }))
            .unwrap()
            .unwrap();
        assert_eq!((c.command.as_str(), c.ready), ("pnpm dev", None));
        assert!(cfg(&json!({ "url": "http://x" })).is_err());
        assert!(cfg(&json!({ "command": "x" })).is_err());
        assert!(cfg(&json!({ "command": "x", "url": "https://x" })).is_err());
        assert!(cfg(&json!({ "command": "x", "url": "http://x", "ready": 3 })).is_err());
    }

    #[test]
    fn a_port_is_picked_only_when_the_config_asks_for_one() {
        let c = PreviewConfig {
            command: "vite --port {port}".into(),
            url: "http://127.0.0.1:{port}/".into(),
            ready: None,
        };
        let p = plan(&c, || Some(4123)).unwrap();
        assert_eq!(p.command, "vite --port 4123");
        assert_eq!(
            (p.url.as_str(), p.ready.as_str()),
            ("http://127.0.0.1:4123/", "http://127.0.0.1:4123/")
        );
        assert_eq!(
            p.env(),
            vec![
                ("HOST".to_owned(), "127.0.0.1".to_owned()),
                ("PORT".to_owned(), "4123".to_owned())
            ]
        );
        let fixed = PreviewConfig {
            command: "serve".into(),
            url: "http://localhost:3000".into(),
            ready: Some("http://localhost:3000/health".into()),
        };
        let p = plan(&fixed, || panic!("no port is wanted")).unwrap();
        assert_eq!(
            (p.port, p.ready.as_str()),
            (None, "http://localhost:3000/health")
        );
        assert!(plan(&c, || None).is_err());
    }

    #[test]
    fn urls_and_status_lines_are_read() {
        assert_eq!(
            parse_url("http://localhost:5173/a?b"),
            Some(("localhost".into(), 5173, "/a?b".into()))
        );
        assert_eq!(parse_url("http://h"), Some(("h".into(), 80, "/".into())));
        assert_eq!(
            parse_url("http://h?x=1"),
            Some(("h".into(), 80, "/?x=1".into()))
        );
        assert_eq!(parse_url("https://h"), None);
        assert_eq!(parse_url("http://:80/"), None);
        assert!(answered("HTTP/1.1 200 OK"));
        assert!(answered("HTTP/1.0 404 Not Found"));
        assert!(!answered("HTTP/1.1 502 Bad Gateway"));
        assert!(!answered(""));
    }

    #[test]
    fn a_server_that_answers_is_ready_and_one_that_is_gone_is_not() {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
        let serve = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        });
        assert_eq!(wait_ready(&url, Duration::from_secs(5), || true), Ok(()));
        serve.join().unwrap();
        let gone = format!("http://127.0.0.1:{}/", free_port().unwrap());
        let err = wait_ready(&gone, Duration::from_secs(5), || false).unwrap_err();
        assert!(err.contains("exited"), "{err}");
    }

    #[test]
    fn a_preview_is_loopback_only() {
        for url in [
            "http://localhost:3000/",
            "http://127.0.0.1:{port}/",
            "http://[::1]:8080/",
            "http://{host}:{port}/",
        ] {
            assert!(cfg(&json!({ "command": "x", "url": url })).is_ok(), "{url}");
        }
        for url in [
            "http://0.0.0.0:{port}/",
            "http://192.168.1.20:3000/",
            "http://example.com/",
            "http://my-mac.local:3000/",
        ] {
            let err = cfg(&json!({ "command": "x", "url": url })).unwrap_err();
            assert!(err.contains("loopback"), "{url}: {err}");
        }
        let err = cfg(
            &json!({ "command": "x", "url": "http://localhost/", "ready": "http://10.0.0.1/" }),
        )
        .unwrap_err();
        assert!(err.contains("loopback"), "{err}");
        let c = PreviewConfig {
            command: "vite --host {host} --port {port}".into(),
            url: "http://{host}:{port}/".into(),
            ready: None,
        };
        let p = plan(&c, || Some(5000)).unwrap();
        assert_eq!(p.command, "vite --host 127.0.0.1 --port 5000");
        assert_eq!(p.url, "http://127.0.0.1:5000/");
        let fixed = PreviewConfig {
            command: "serve".into(),
            url: "http://localhost:3000/".into(),
            ready: None,
        };
        assert_eq!(
            plan(&fixed, || None).unwrap().env(),
            vec![("HOST".to_owned(), "127.0.0.1".to_owned())]
        );
    }

    #[test]
    fn a_server_on_every_address_is_exposed_and_one_on_loopback_is_not() {
        let addresses = local_addresses();
        assert!(
            addresses.iter().all(|ip| !ip.is_loopback()),
            "{addresses:?}"
        );
        let quick = Duration::from_millis(500);
        let local = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = local.local_addr().unwrap().port();
        assert_eq!(exposed(port, &addresses, quick), None);
        let every = TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let port = every.local_addr().unwrap().port();
        // A machine with no address beyond loopback has nothing to expose.
        if let Some(ip) = addresses.iter().find(|ip| ip.is_ipv4()) {
            assert_eq!(
                exposed(port, &addresses, quick),
                Some(SocketAddr::new(*ip, port))
            );
        }
    }
}
