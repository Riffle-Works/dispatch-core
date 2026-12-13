//! Webhooks through the method table with a fake receiver.

use std::cell::RefCell;
use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use serde_json::{Value, json};

use super::deliver::{KEEP_EVENTS_MS, Post, prune_events, queue, send};
use super::model;
use crate::homes::Homes;

/// One post as the receiver got it: its headers and body.
type Got = (Vec<(String, String)>, String);

/// Answers each post with the next status, and keeps what was sent.
struct Receiver {
    answers: RefCell<Vec<Result<u16, String>>>,
    got: RefCell<Vec<Got>>,
}

impl Receiver {
    fn new(answers: Vec<Result<u16, String>>) -> Self {
        Receiver {
            answers: RefCell::new(answers),
            got: RefCell::default(),
        }
    }
}

impl Post for Receiver {
    fn post(&self, _url: &str, headers: &[(&str, String)], body: &str) -> Result<u16, String> {
        let headers = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect();
        self.got.borrow_mut().push((headers, body.to_owned()));
        self.answers.borrow_mut().remove(0)
    }
}

fn kernel() -> (Kernel, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let homes = Arc::new(Homes::new(dir.path().join("projects")));
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let k = Kernel::in_memory(
        info,
        crate::methods::table_with(homes),
        EventConfig::default(),
    )
    .unwrap();
    call(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    (k, dir)
}

fn call(k: &Kernel, method: &str, params: Value) -> Value {
    k.call(Caller::new(Transport::InProcess), method, params)
        .unwrap_or_else(|e| panic!("{method}: {}", e.message))
}

fn header<'h>(headers: &'h [(String, String)], name: &str) -> &'h str {
    &headers.iter().find(|(k, _)| k == name).unwrap().1
}

#[test]
fn an_event_is_posted_signed_and_retried_until_it_lands() {
    let (k, _dir) = kernel();
    call(
        &k,
        "task.create",
        json!({ "project": "p", "title": "Before" }),
    );
    let hook = call(
        &k,
        "webhook.add",
        json!({ "project": "p", "url": "https://example.com/h" }),
    );
    let (id, secret) = (
        hook["id"].as_i64().unwrap(),
        hook["secret"].as_str().unwrap().to_owned(),
    );
    call(
        &k,
        "task.create",
        json!({ "project": "p", "title": "After" }),
    );

    queue(&k, 0).unwrap();
    // The receiver fails once, then takes it.
    let receiver = Receiver::new(vec![Ok(500), Ok(204)]);
    send(&k, &receiver, 0).unwrap();
    let listed = call(&k, "webhook.deliveries", json!({ "id": id }));
    let first = &listed["deliveries"][0];
    assert_eq!(first["state"], "pending", "{listed}");
    assert_eq!(first["attempts"], 1);
    assert_eq!(first["status"], 500);
    let next = first["nextMs"].as_i64().unwrap();

    // Not due yet: nothing is sent.
    send(&k, &receiver, next - 1).unwrap();
    assert_eq!(receiver.got.borrow().len(), 1);
    send(&k, &receiver, next).unwrap();
    let listed = call(&k, "webhook.deliveries", json!({ "id": id }));
    assert_eq!(listed["deliveries"][0]["state"], "delivered", "{listed}");

    // Only the event after the hook was added, and it verifies.
    let got = receiver.got.borrow();
    let (headers, body) = &got[1];
    let sent: Value = serde_json::from_str(body).unwrap();
    assert_eq!(sent["type"], header(headers, "x-dispatch-event"));
    assert!(body.contains("After") && !body.contains("Before"), "{body}");
    let ts: i64 = header(headers, "x-dispatch-timestamp").parse().unwrap();
    assert_eq!(
        header(headers, "x-dispatch-signature"),
        model::signature(&secret, ts, body)
    );
    // The list never shows the secret.
    let hooks = call(&k, "webhook.list", json!({ "project": "p" }));
    assert!(!hooks.to_string().contains(&secret));
}

#[test]
fn a_delivery_out_of_tries_fails_and_other_projects_are_not_sent() {
    let (k, _dir) = kernel();
    let other = tempfile::tempdir().unwrap();
    call(
        &k,
        "project.add",
        json!({ "path": other.path(), "name": "q" }),
    );
    let hook = call(
        &k,
        "webhook.add",
        json!({ "project": "p", "url": "https://example.com/h", "events": ["task.*"] }),
    );
    let id = hook["id"].as_i64().unwrap();
    call(
        &k,
        "task.create",
        json!({ "project": "q", "title": "Theirs" }),
    );
    queue(&k, 0).unwrap();
    assert_eq!(
        call(&k, "webhook.deliveries", json!({ "id": id }))["deliveries"],
        json!([])
    );

    call(
        &k,
        "task.create",
        json!({ "project": "p", "title": "Ours" }),
    );
    queue(&k, 0).unwrap();
    let mut now = 0;
    let answers = (0..model::MAX_ATTEMPTS)
        .map(|_| Err("refused".to_owned()))
        .collect();
    let receiver = Receiver::new(answers);
    for _ in 0..model::MAX_ATTEMPTS {
        send(&k, &receiver, now).unwrap();
        now += model::MAX_RETRY_MS;
    }
    let listed = call(&k, "webhook.deliveries", json!({ "id": id }));
    let all = listed["deliveries"].as_array().unwrap();
    assert!(all.iter().all(|d| d["state"] == "failed"), "{listed}");
    assert_eq!(all[0]["attempts"], model::MAX_ATTEMPTS);
    assert_eq!(all[0]["error"], "refused");
}

#[test]
fn a_hook_needs_a_web_url_and_event_names() {
    let (k, _dir) = kernel();
    let caller = Caller::new(Transport::InProcess);
    for params in [
        json!({ "project": "p", "url": "file:///etc/passwd" }),
        json!({ "project": "p", "url": "https://x", "events": [] }),
        json!({ "project": "p", "url": "https://x", "events": ["a b"] }),
    ] {
        assert!(k.call(caller, "webhook.add", params).is_err());
    }
}

/// The events left: their seqs, oldest first.
fn seqs(k: &Kernel) -> Vec<i64> {
    k.read(|c| {
        let mut stmt = c.prepare("SELECT seq FROM events ORDER BY seq")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
    .unwrap()
}

#[test]
fn old_events_go_once_every_hook_has_queued_them() {
    let (k, _dir) = kernel();
    call(&k, "task.create", json!({ "project": "p", "title": "A" }));
    call(
        &k,
        "webhook.add",
        json!({ "project": "p", "url": "https://example.com/h" }),
    );
    let queued = *seqs(&k).last().unwrap();
    call(&k, "task.create", json!({ "project": "p", "title": "B" }));
    let all = seqs(&k);
    let last = *all.last().unwrap();

    // Recent events stay.
    assert_eq!(prune_events(&k, kernel::now_ms()).unwrap(), 0);
    // Old ones the hook has not queued stay too.
    let later = kernel::now_ms() + KEEP_EVENTS_MS + 1;
    prune_events(&k, later).unwrap();
    let left = seqs(&k);
    let unqueued: Vec<i64> = all.iter().copied().filter(|s| *s > queued).collect();
    assert_eq!(left, unqueued, "B's events wait for the hook");

    // Once queued, all go but the newest, which keeps the last seq.
    queue(&k, 0).unwrap();
    prune_events(&k, later).unwrap();
    assert_eq!(seqs(&k), [last]);
    assert_eq!(k.seq().unwrap(), u64::try_from(last).unwrap());
}
