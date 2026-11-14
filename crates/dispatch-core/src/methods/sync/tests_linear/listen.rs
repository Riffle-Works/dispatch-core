//! A browser sign-in that finishes by itself: the core's loopback listener
//! (on an ephemeral port here) finishes it when the browser lands with the
//! right state, and falls back to pasting when its port is taken.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use integrate::http::{Http, Request, Response};
use integrate::tracker::TrackerError;

use super::super::browser::{Browser, Status};
use super::super::sign_in::start_listening;
use super::*;

/// Canned answers that may cross to the listener's thread.
struct Answers(Mutex<VecDeque<(u16, &'static str)>>);

impl Http for Answers {
    fn send(&self, _request: &Request) -> Result<Response, TrackerError> {
        let (status, body) = self.0.lock().unwrap().pop_front().unwrap();
        Ok(Response {
            status,
            headers: Vec::new(),
            body: body.into(),
        })
    }
}

fn answers() -> Answers {
    Answers(Mutex::new(VecDeque::from([
        (
            200,
            r#"{"access_token":"a1","refresh_token":"r1","expires_in":86399}"#,
        ),
        (
            200,
            r#"{"data":{"viewer":{"id":"u-1","name":"Ann <Admin>"},"organization":{"id":"o","name":"Acme"}}}"#,
        ),
    ])))
}

fn get(port: u16, target: &str) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    answer
}

#[test]
fn the_browser_landing_finishes_the_sign_in_by_itself_once() {
    let keys = tempfile::tempdir().unwrap();
    let secrets = Arc::new(Secrets::new(keys.path().join("keys")));
    let started = person::start(
        &secrets,
        &[9u8; 64],
        "client",
        integrate::oauth::REDIRECT,
        kernel::now_ms(),
    )
    .unwrap();
    let state = started.1.clone();
    let browser = Browser::default();
    let http = answers();
    let (keep, actor) = (secrets.clone(), me());
    let port = browser
        .begin(
            0,
            state.clone(),
            Box::new(move |target: &str| {
                person::finish(&keep, &http, target, &actor, kernel::now_ms())
                    .map(|v| v.person.unwrap().name)
                    .map_err(|e| e.message)
            }),
        )
        .unwrap();
    assert_eq!(browser.status(), Status::Waiting);
    assert!(person::view_now(&secrets, &browser).unwrap().waiting);

    let stranger = get(port, "/linear/callback?code=c&state=not-it");
    assert!(stranger.starts_with("HTTP/1.1 400"), "{stranger}");
    assert_eq!(
        browser.status(),
        Status::Waiting,
        "a wrong state is ignored"
    );

    let page = get(port, &format!("/linear/callback?code=c&state={state}"));
    assert!(
        page.contains("Signed in to Linear as Ann &lt;Admin&gt;. You can close this tab."),
        "{page}"
    );
    let until = Instant::now() + Duration::from_secs(5);
    while browser.status() == Status::Waiting && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let now = person::view_now(&secrets, &browser).unwrap();
    assert!(now.signed_in && !now.waiting && now.failure.is_none());
    let shown = serde_json::to_string(&now).unwrap();
    assert!(!shown.contains("a1") && !shown.contains("r1"), "{shown}");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "the listener closed"
    );
}

#[test]
fn a_taken_port_falls_back_to_pasting_the_address() {
    let keys = tempfile::tempdir().unwrap();
    let secrets = Arc::new(Secrets::new(keys.path().join("keys")));
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let started = person::start(
        &secrets,
        &[9u8; 64],
        "client",
        integrate::oauth::REDIRECT,
        kernel::now_ms(),
    )
    .unwrap();
    let answer = start_listening(
        &secrets,
        &Browser::default(),
        port,
        started,
        Box::new(answers()),
        &me(),
    );
    assert!(!answer.waiting);
    assert!(answer.authorize_url.is_some());
    let next = answer.next.unwrap();
    assert!(
        next.contains("signInFinish") && next.contains(&port.to_string()),
        "{next}"
    );
}
