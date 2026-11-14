//! The loopback listener a browser sign-in to Linear lands on.
//!
//! Linear sends the browser to `http://127.0.0.1:<port>/linear/callback`
//! with `code` and `state`. While a sign-in waits, the core listens there
//! (on 127.0.0.1 only, never another address) for up to five minutes. It
//! answers only `GET` on that one path, and only when `state` is this
//! sign-in's; anything else gets an error page and the listener keeps
//! waiting. The first matching request finishes the sign-in and closes it.
//! Nothing here logs: the address carries the code.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use integrate::oauth::{self, CALLBACK_PATH};

/// How long a browser sign-in waits for Linear to send the browser back.
pub const WAIT: Duration = Duration::from_mins(5);
/// The most of a request read: its first line and headers.
const MOST: usize = 8 * 1024;
const POLL: Duration = Duration::from_millis(100);

/// What to do with one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not this sign-in's: answer with this status and text, keep waiting.
    Reject(u16, &'static str),
    /// This sign-in's landing, its request target to finish with.
    Accept(String),
}

/// Judge a request by its head: `GET` on the callback path, carrying
/// this sign-in's `state`.
pub fn judge(head: &str, state: &str) -> Verdict {
    let mut words = head.lines().next().unwrap_or("").split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let path = target.split(['?', '#']).next().unwrap_or("");
    if path != CALLBACK_PATH {
        return Verdict::Reject(404, "Nothing is here.");
    }
    if method != "GET" {
        return Verdict::Reject(405, "Only GET is answered here.");
    }
    match oauth::query_value(target, "state") {
        Some(s) if oauth::same(&s, state) => Verdict::Accept(target.to_owned()),
        _ => Verdict::Reject(
            400,
            "This address is not from the Linear sign-in that is waiting. Start again with `dispatch-core linear signIn`.",
        ),
    }
}

/// Escape text for an HTML page.
pub fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            '\'' => "&#39;".into(),
            c => c.to_string(),
        })
        .collect()
}

/// The page the browser lands on once the sign-in finished, or failed.
pub fn landing(result: &Result<String, String>) -> (u16, String) {
    match result {
        Ok(name) => (
            200,
            format!(
                "Signed in to Linear as {}. You can close this tab.",
                escape(name)
            ),
        ),
        Err(why) => (
            400,
            format!(
                "The Linear sign-in did not finish: {}. Run `dispatch-core linear signIn` again.",
                escape(why.trim_end_matches('.'))
            ),
        ),
    }
}

/// How the listener stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// A matching request came; the sign-in's name, or why it failed.
    Finished(Result<String, String>),
    TimedOut,
    /// Another sign-in started, or one was finished by hand.
    Cancelled,
}

/// Listen on 127.0.0.1 at `port` (0 picks a free one, for tests).
pub fn bind(port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Bad Request",
    }
}

fn respond(stream: &mut TcpStream, status: u16, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Dispatch</title><p style=\"font:16px system-ui;margin:3em\">{text}</p>\n"
    );
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    // The browser may already be gone; nothing to do about it.
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

/// Read a request's head, up to the blank line or [`MOST`] bytes.
fn read_head(stream: &mut TcpStream) -> String {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while head.len() < MOST && !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// Answer requests until one is this sign-in's landing (finished with
/// `finish`, which gets its request target), `deadline` passes, or
/// `cancel` is set. The caller closes the listener by dropping it.
pub fn serve(
    listener: &TcpListener,
    state: &str,
    deadline: Instant,
    cancel: &AtomicBool,
    finish: impl FnOnce(&str) -> Result<String, String>,
) -> Ended {
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ended::Cancelled;
        }
        if Instant::now() >= deadline {
            return Ended::TimedOut;
        }
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(POLL);
            continue;
        };
        match judge(&read_head(&mut stream), state) {
            Verdict::Reject(status, text) => respond(&mut stream, status, text),
            Verdict::Accept(target) => {
                let result = finish(&target);
                let (status, text) = landing(&result);
                respond(&mut stream, status, &text);
                return Ended::Finished(result);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// Send a raw request and read the whole answer.
    fn ask(port: u16, request: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        answer
    }

    fn get(port: u16, target: &str) -> String {
        ask(
            port,
            &format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
    }

    #[test]
    fn a_request_is_judged_by_method_path_and_state() {
        let ok = "GET /linear/callback?code=c&state=s1 HTTP/1.1\r\n\r\n";
        assert_eq!(
            judge(ok, "s1"),
            Verdict::Accept("/linear/callback?code=c&state=s1".into())
        );
        assert!(matches!(judge(ok, "s2"), Verdict::Reject(400, _)));
        assert!(matches!(
            judge("GET /linear/callback?code=c HTTP/1.1\r\n", "s1"),
            Verdict::Reject(400, _)
        ));
        assert!(matches!(
            judge("POST /linear/callback?state=s1 HTTP/1.1\r\n", "s1"),
            Verdict::Reject(405, _)
        ));
        assert!(matches!(
            judge("GET /favicon.ico HTTP/1.1\r\n", "s1"),
            Verdict::Reject(404, _)
        ));
        assert!(matches!(
            judge("GET /linear/callbackx?state=s1 HTTP/1.1\r\n", "s1"),
            Verdict::Reject(404, _)
        ));
    }

    #[test]
    fn the_landing_page_escapes_the_name() {
        let (status, page) = landing(&Ok("<b>Ann & \"Bo\"</b>".into()));
        assert_eq!(status, 200);
        assert_eq!(
            page,
            "Signed in to Linear as &lt;b&gt;Ann &amp; &quot;Bo&quot;&lt;/b&gt;. You can close this tab."
        );
    }

    #[test]
    fn the_listener_binds_only_loopback_rejects_strangers_and_closes_after_one_landing() {
        let listener = bind(0).unwrap();
        let addr = listener.local_addr().unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        let port = addr.port();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let cancel = AtomicBool::new(false);
        let server = std::thread::spawn(move || {
            serve(
                &listener,
                "right",
                Instant::now() + Duration::from_secs(30),
                &cancel,
                |target| {
                    seen.fetch_add(1, Ordering::SeqCst);
                    assert!(target.contains("code=the-code"));
                    Ok("Wyat <3".into())
                },
            )
        });
        let posted = ask(
            port,
            "POST /linear/callback?code=x&state=right HTTP/1.1\r\n\r\n",
        );
        assert!(posted.starts_with("HTTP/1.1 405"), "{posted}");
        assert!(get(port, "/elsewhere?state=right").starts_with("HTTP/1.1 404"));
        let wrong = get(port, "/linear/callback?code=x&state=wrong");
        assert!(wrong.starts_with("HTTP/1.1 400"), "{wrong}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "nothing finished yet");
        let done = get(port, "/linear/callback?code=the-code&state=right");
        assert!(done.starts_with("HTTP/1.1 200"), "{done}");
        assert!(done.contains("Signed in to Linear as Wyat &lt;3. You can close this tab."));
        assert_eq!(
            server.join().unwrap(),
            Ended::Finished(Ok("Wyat <3".into()))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err(),
            "the listener closed after its one landing"
        );
    }

    #[test]
    fn the_listener_gives_up_at_its_deadline_or_when_cancelled() {
        let cancel = AtomicBool::new(false);
        let ended = serve(&bind(0).unwrap(), "s", Instant::now(), &cancel, |_| {
            Ok(String::new())
        });
        assert_eq!(ended, Ended::TimedOut);
        cancel.store(true, Ordering::SeqCst);
        let ended = serve(
            &bind(0).unwrap(),
            "s",
            Instant::now() + WAIT,
            &cancel,
            |_| Ok(String::new()),
        );
        assert_eq!(ended, Ended::Cancelled);
    }
}
