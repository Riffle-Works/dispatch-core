//! A Slack post through to the board and back, without Slack: a fake
//! answers its Web API, and nothing opens a socket.

use std::cell::RefCell;
use std::sync::Arc;

use integrate::http::Canned;
use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use runner::forge::{Forge, Merged, OpenPull, PullNow, Said};
use serde_json::{Value, json};

use super::config::{Channel, Config, Workspace};
use super::filing::{Desk, Heard};
use super::intake::Posted;
use super::rest::Rest;
use super::{made, reply, take};
use crate::homes::Homes;
use crate::methods::task::board::Board;

fn call(k: &Kernel, method: &str, params: Value) -> Value {
    k.call(Caller::new(Transport::InProcess), method, params)
        .unwrap_or_else(|e| panic!("{method}: {}", e.message))
}

struct Here {
    k: Kernel,
    board: Board,
    config: Config,
    _dir: tempfile::TempDir,
}

fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    let homes = Arc::new(Homes::new(dir.path().join("projects")));
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let k = Kernel::in_memory(
        info,
        crate::methods::table_with(homes.clone()),
        EventConfig::default(),
    )
    .unwrap();
    call(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let board = Board {
        homes,
        links: crate::links::Links::new(dir.path()),
        sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
    };
    let config = Config {
        app_token: "xapp-1".into(),
        bot_token: Some("xoxb-1".into()),
        project: "p".into(),
        channels: vec!["C1".into()],
        names: vec![Channel {
            id: "C1".into(),
            name: "bugs".into(),
        }],
        replies: true,
        workspace: Some(Workspace {
            name: "Acme".into(),
            url: "https://acme.slack.com/".into(),
        }),
    };
    Here {
        k,
        board,
        config,
        _dir: dir,
    }
}

fn post(channel: &str, ts: &str) -> Posted {
    Posted {
        channel: channel.into(),
        user: "U1".into(),
        text: "Checkout fails\nsteps: …".into(),
        ts: ts.into(),
        files: vec![],
    }
}

fn titles(h: &Here) -> usize {
    call(&h.k, "task.list", json!({ "project": "p" }))["tasks"]
        .as_array()
        .unwrap()
        .len()
}

/// A GitHub that says of every pull request whether it merged.
#[derive(Debug)]
struct Says(bool);

impl Forge for Says {
    fn repo(&self, _: &Kernel, _: &str) -> Option<String> {
        None
    }
    fn open(&self, _: &Kernel, _: &str, _: &OpenPull) -> Result<PullNow, String> {
        Err("no".into())
    }
    fn find(&self, _: &Kernel, _: &str, _: &str) -> Result<Option<PullNow>, String> {
        Ok(None)
    }
    fn describe(&self, _: &Kernel, _: &str, _: u64, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn get(&self, _: &Kernel, _: &str, number: u64) -> Result<PullNow, String> {
        Ok(PullNow {
            number,
            url: String::new(),
            state: "closed".into(),
            merged: self.0,
            merged_as: None,
            head_sha: String::new(),
        })
    }
    fn feedback(&self, _: &Kernel, _: &str, _: u64) -> Result<Vec<Said>, String> {
        Ok(vec![])
    }
    fn ci(&self, _: &Kernel, _: &str, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn merge(&self, _: &Kernel, _: &str, _: u64, _: &str) -> Result<Merged, String> {
        Err("no".into())
    }
}

const ME: &str = r#"{"ok":true,"team":"Acme","url":"https://acme.slack.com/"}"#;
const DONE: &str = r#"{"ok":true}"#;

fn slack(canned: &Canned) -> Rest<&Canned> {
    Rest {
        http: canned,
        base: "https://s/api".into(),
        token: "xoxb-1".into(),
    }
}

/// Look for merges, with Slack answering `answers`; what was posted.
fn look(h: &Here, forge: &dyn Forge, answers: &[(u16, &str)], now: i64) -> Vec<Value> {
    let canned = Canned::new(answers.iter().copied());
    reply::look(&h.k, &h.board, forge, &h.config, Some(&slack(&canned)), now).unwrap();
    canned
        .sent
        .borrow()
        .iter()
        .filter(|r| r.url.ends_with("chat.postMessage"))
        .map(|r| serde_json::from_str(r.body.as_deref().unwrap()).unwrap())
        .collect()
}

/// A look that posts nothing.
fn quiet(h: &Here, forge: &dyn Forge, now: i64) {
    assert_eq!(look(h, forge, &[], now), Vec::<Value>::new());
}

fn reported(h: &Here) -> String {
    take(&h.k, &h.board, &h.config, &post("C1", "17.01"))
        .unwrap()
        .unwrap()
}

fn set(h: &Here, id: &str, params: &Value) {
    let mut all = json!({ "project": "p", "id": id });
    all.as_object_mut()
        .unwrap()
        .extend(params.as_object().unwrap().clone());
    call(&h.k, "task.set", all);
}

/// Done through pull request `n`, as a teammate's core leaves a task.
fn land(h: &Here, id: &str, n: u64) {
    set(
        h,
        id,
        &json!({ "status": "landed", "fields": { "pullRequest": { "number": n, "url": "u" } } }),
    );
}

fn soon() -> i64 {
    kernel::now_ms() + 1000
}

#[test]
fn a_post_in_a_watched_channel_becomes_one_fenced_triage_task() {
    let h = here();
    let id = take(&h.k, &h.board, &h.config, &post("C1", "1.0"))
        .unwrap()
        .unwrap();
    // The same post again, or one in another channel: nothing new.
    for again in [post("C1", "1.0"), post("C9", "2.0")] {
        assert_eq!(take(&h.k, &h.board, &h.config, &again).unwrap(), None);
    }
    assert_eq!(titles(&h), 1);
    let task = call(&h.k, "task.get", json!({ "project": "p", "id": id }));
    assert_eq!(task["fields"]["title"], "Slack message in #bugs");
    let body = task["fields"]["body"].as_str().unwrap();
    assert!(body.starts_with("[dispatch:outside "), "{body}");
    assert_eq!(task["fields"]["derivedFrom"], "slack:C1/1.0");
    assert_eq!(
        task["fields"]["links"][0]["url"],
        "https://acme.slack.com/archives/C1/p10"
    );

    // The gateway's own record says where it came from; a task anyone
    // writes with the same fields is not in it.
    let project =
        h.k.read(|conn| crate::methods::project::resolve(conn, "p"))
            .unwrap();
    let recorded = |id: &str| {
        h.k.read(|conn| made::channel(conn, &project.id, id))
            .unwrap()
    };
    assert_eq!(recorded(&id).as_deref(), Some("C1"));
    let forged = call(
        &h.k,
        "task.create",
        json!({ "project": "p", "title": "Slack message in C1",
                "fields": { "derivedFrom": "slack:C1/9.0" } }),
    );
    let forged = forged["task"]["id"].as_str().unwrap();
    assert_eq!(recorded(forged), None, "not made by the gateway");

    // A message whose task was deleted is not filed again.
    call(&h.k, "task.remove", json!({ "project": "p", "id": id }));
    assert_eq!(
        take(&h.k, &h.board, &h.config, &post("C1", "1.0")).unwrap(),
        None
    );
}

#[test]
fn a_report_is_offered_to_agents_only_once_a_person_takes_it_on() {
    let h = here();
    let id = reported(&h);
    let next = || call(&h.k, "task.next", json!({ "project": "p" })).to_string();
    assert!(!next().contains(&id), "nobody looked at it yet");
    set(&h, &id, &json!({ "status": "ready" }));
    assert!(next().contains(&id));
}

#[test]
fn the_thread_hears_once_when_the_fix_merges() {
    let h = here();
    let id = reported(&h);
    quiet(&h, &Says(true), soon());
    land(&h, &id, 57);
    let said = look(&h, &Says(true), &[(200, ME), (200, DONE)], soon());
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["channel"], "C1");
    assert_eq!(said[0]["thread_ts"], "17.01");
    assert_eq!(
        said[0]["text"],
        "A fix for this has merged (pull request #57)."
    );
    quiet(&h, &Says(true), soon());
    let shown = call(&h.k, "slack.status", json!({}));
    assert_eq!(shown["replied"][0]["state"], "sent", "{shown}");
}

#[test]
fn a_task_done_without_a_merge_says_nothing() {
    let h = here();
    let id = reported(&h);
    // Moved to done by hand.
    set(&h, &id, &json!({ "status": "landed" }));
    quiet(&h, &Says(true), soon());
    // Its pull request is closed, not merged; asked again only later.
    land(&h, &id, 57);
    quiet(&h, &Says(false), soon());
    quiet(&h, &Says(true), soon());
    let later = soon() + 10 * 60 * 1000;
    let said = look(&h, &Says(true), &[(200, ME), (200, DONE)], later);
    assert_eq!(said.len(), 1);
}

#[test]
fn a_duplicate_hears_of_the_fix_it_is_the_same_as() {
    let h = here();
    let id = reported(&h);
    let same = call(&h.k, "task.create", json!({ "project": "p", "title": "x" }));
    let same = same["task"]["id"].as_str().unwrap().to_owned();
    set(&h, &id, &json!({ "fields": { "duplicateOf": same } }));
    quiet(&h, &Says(true), soon());
    land(&h, &same, 9);
    let said = look(&h, &Says(true), &[(200, ME), (200, DONE)], soon());
    assert_eq!(said.len(), 1);
}

#[test]
fn with_replies_off_a_merge_is_noted_and_never_said_later() {
    let mut h = here();
    let id = reported(&h);
    land(&h, &id, 57);
    h.config.replies = false;
    quiet(&h, &Says(true), soon());
    h.config.replies = true;
    quiet(&h, &Says(true), soon());
}

#[test]
fn offline_waits_and_no_answer_to_the_post_is_never_said_twice() {
    let h = here();
    let id = reported(&h);
    land(&h, &id, 57);
    // Slack cannot be reached: nothing was posted, so it is tried again.
    quiet(&h, &Says(true), soon());
    let later = soon() + 60 * 60 * 1000;
    // The post itself got no answer: it may be there.
    assert_eq!(look(&h, &Says(true), &[(200, ME)], later).len(), 1);
    let much_later = later + 24 * 60 * 60 * 1000;
    quiet(&h, &Says(true), much_later);
    let shown = call(&h.k, "slack.status", json!({}));
    assert_eq!(shown["replied"][0]["state"], "failed", "{shown}");
}

#[test]
fn what_was_posted_while_away_is_filed_once_back() {
    let h = here();
    let problem = RefCell::new(None);
    let wrong = |p: Option<String>| *problem.borrow_mut() = p;
    // The first connection starts from now: nothing from before is read.
    let canned = Canned::new::<&str>([]);
    let mut desk = Desk::new(&h.k, &h.board, &h.config, Some(slack(&canned)), &wrong);
    desk.hear(Heard::Connected);
    assert!(canned.sent.borrow().is_empty());
    let from = h.k.read(|c| made::seen(c, "C1")).unwrap().unwrap();
    let ts = |after: u64| {
        let secs: u64 = from.split('.').next().unwrap().parse().unwrap();
        format!("{}.000100", secs + after)
    };
    desk.hear(Heard::Post(post("C1", &ts(5))));

    // Back after a while: two messages, one reply in a thread, one known.
    let message = |after: u64, text: &str| json!({ "type": "message", "user": "U1", "text": text, "ts": ts(after) });
    let mut reply = message(7, "Me too");
    reply["thread_ts"] = json!(ts(5));
    let page = json!({ "ok": true, "messages": [
        message(9, "Second"), message(8, "First"), reply, message(5, "Known") ] });
    let canned = Canned::new([(200, page.to_string())]);
    let mut desk = Desk::new(&h.k, &h.board, &h.config, Some(slack(&canned)), &wrong);
    desk.hear(Heard::Connected);
    assert!(
        canned.sent.borrow()[0]
            .url
            .contains(&format!("oldest={}", ts(5)))
    );
    assert_eq!(titles(&h), 3);
    assert_eq!(h.k.read(|c| made::seen(c, "C1")).unwrap(), Some(ts(9)));
    assert_eq!(*problem.borrow(), None);
}

#[test]
fn a_message_that_could_not_be_filed_is_kept_and_tried_again() {
    let mut h = here();
    h.config.project = "gone".into();
    let problem = RefCell::new(None);
    let wrong = |p: Option<String>| *problem.borrow_mut() = p;
    let canned = Canned::new::<&str>([]);
    h.k.write(|w| made::see(w.conn(), "C1", "10.0")).unwrap();
    let mut desk = Desk::new(&h.k, &h.board, &h.config, Some(slack(&canned)), &wrong);
    desk.hear(Heard::Post(post("C1", "11.0")));
    assert!(problem.borrow().as_ref().unwrap().contains("not filed"));
    // Where it was read up to stays before it, so a restart finds it too.
    assert_eq!(
        h.k.read(|c| made::seen(c, "C1")).unwrap().as_deref(),
        Some("10.0")
    );
    desk.retry();
    assert_eq!(titles(&h), 0);
    let project = h.k.read(|c| crate::methods::project::resolve(c, "p"));
    let dir = project.unwrap().path;
    let other = std::path::Path::new(&dir).join("gone");
    std::fs::create_dir_all(&other).unwrap();
    call(
        &h.k,
        "project.add",
        json!({ "path": other, "name": "gone" }),
    );
    desk.retry();
    assert_eq!(*problem.borrow(), None);
    assert_eq!(
        h.k.read(|c| made::seen(c, "C1")).unwrap().as_deref(),
        Some("11.0")
    );
}

#[test]
fn connect_needs_an_app_token_and_channel_ids() {
    let h = here();
    let caller = Caller::new(Transport::InProcess);
    for params in [
        json!({ "project": "p", "appToken": "xoxb-1", "channels": ["C1"] }),
        json!({ "project": "p", "appToken": "xapp-1", "channels": [] }),
        json!({ "project": "p", "appToken": "xapp-1", "channels": ["#general"] }),
        json!({ "project": "p", "appToken": "xapp-1", "channels": ["C1"], "botToken": "xapp-1" }),
    ] {
        assert!(h.k.call(caller, "slack.connect", params).is_err());
    }
    assert!(
        h.k.call(caller, "slack.set", json!({ "replies": false }))
            .is_err()
    );
}
