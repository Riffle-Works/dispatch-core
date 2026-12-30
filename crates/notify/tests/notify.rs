//! Lane E of the Linear parity plan: subscriptions (E1), the inbox (E2),
//! delivery (E3) and reminders and due dates (E4), over a real line.

use home::{Command, HomeRules};
use notify::Me;
use notify::delivery::{self, Channels, Settings};
use notify::inbox::{At, Kind, inbox};
use notify::subscribers::{choose, subscribers};
use sequence::Sequencer;
use serde_json::{Value, json};

const T: &str = "t-000001";
const DAY: i64 = 24 * 60 * 60 * 1000;

struct Line {
    log: Sequencer<HomeRules>,
    n: i64,
}

impl Line {
    fn new() -> Line {
        let mut line = Line {
            log: Sequencer::in_memory().unwrap(),
            n: 0,
        };
        line.send(
            "human:alice",
            json!({ "type": "create", "id": T, "fields": { "title": "Ship it", "creator": "human:alice" } }),
        );
        line
    }

    fn send(&mut self, actor: &str, command: Value) {
        self.n += 1;
        let command: Command = serde_json::from_value(command).unwrap();
        let out = self
            .log
            .submit(&format!("c{}", self.n), actor, self.n * 1_000, &command)
            .unwrap();
        assert!(
            matches!(out.ack, home::Ack::Applied { .. }),
            "{:?}",
            out.ack
        );
    }

    fn set(&mut self, actor: &str, fields: &Value) {
        self.send(actor, json!({ "type": "set", "id": T, "fields": fields }));
    }

    fn comment(&mut self, actor: &str, text: &str) {
        self.send(
            actor,
            json!({ "type": "append", "id": T, "kind": "comment", "entry": text }),
        );
    }

    fn inbox(&self, me: &str, now_ms: i64) -> Vec<notify::inbox::Notification> {
        let board = self.log.state();
        let time_of = |seq: u64| Some(i64::try_from(seq).unwrap() * 1_000);
        let open = |s: &str| s != "done";
        inbox(
            board,
            &Me::of(board, me),
            &At {
                now_ms,
                time_of: &time_of,
                open: &open,
            },
        )
    }

    fn kinds(&self, me: &str, now_ms: i64) -> Vec<Kind> {
        self.inbox(me, now_ms).iter().map(|n| n.kind).collect()
    }
}

// E1, test first: assigning, commenting and mentioning each subscribe the
// person once.
#[test]
fn assigning_commenting_and_mentioning_each_subscribe_once() {
    let mut line = Line::new();
    line.set("human:alice", &json!({ "assignee": "human:bob" }));
    line.comment("human:bob", "on it");
    line.comment("human:bob", "and again, cc @carol");
    line.set("human:alice", &json!({ "body": "@carol and @carol" }));
    let board = line.log.state();
    assert_eq!(
        subscribers(board, T),
        vec!["human:alice", "human:bob", "human:carol"]
    );
}

#[test]
fn anyone_may_follow_or_stop_following() {
    let mut line = Line::new();
    let chosen = choose(&[], "human:dan", true);
    let chosen = choose(&chosen, "human:alice", false);
    line.set("human:dan", &json!({ "subscribers": chosen }));
    assert_eq!(subscribers(line.log.state(), T), vec!["human:dan"]);
    let back = choose(&chosen, "human:alice", true);
    assert_eq!(back, vec!["human:dan", "human:alice"]);
}

// E2, test first: board events and subscriptions make notifications.
#[test]
fn a_teammates_comment_on_my_task_is_in_my_inbox_and_mine_is_not() {
    let mut line = Line::new();
    line.set("human:alice", &json!({ "assignee": "human:bob" }));
    line.comment("human:carol", "looks good");
    line.comment("human:bob", "thanks");
    line.set("human:carol", &json!({ "status": "started" }));
    let bob = line.inbox("human:bob", 10_000);
    let kinds: Vec<Kind> = bob.iter().map(|n| n.kind).collect();
    assert_eq!(kinds, vec![Kind::Status, Kind::Commented, Kind::Assigned]);
    assert_eq!(bob[1].actor.as_deref(), Some("human:carol"));
    assert_eq!(bob[1].detail.as_deref(), Some("looks good"));
    assert_eq!(bob[0].detail.as_deref(), Some("started"));
    // Read twice, the same ids: nothing appears twice.
    let again: Vec<String> = line
        .inbox("human:bob", 20_000)
        .into_iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(again, bob.iter().map(|n| n.id.clone()).collect::<Vec<_>>());
    // Alice follows it (she made it) and hears carol, not herself.
    assert_eq!(
        line.kinds("human:alice", 10_000),
        vec![Kind::Status, Kind::Commented, Kind::Commented]
    );
}

#[test]
fn a_mention_notifies_even_someone_not_following() {
    let mut line = Line::new();
    line.comment("human:alice", "what do you think, @erin?");
    assert_eq!(line.kinds("human:erin", 10_000), vec![Kind::Mentioned]);
    line.comment("human:alice", "`@erin` in code is not a mention");
    assert_eq!(
        line.kinds("human:erin", 10_000),
        vec![Kind::Commented, Kind::Mentioned]
    );
}

// E4, test first: a reminder fires once at its time.
#[test]
fn a_reminder_fires_once_at_its_time() {
    let mut line = Line::new();
    line.set(
        "human:bob",
        &json!({ "reminders": [{ "who": "human:bob", "atMs": 50_000, "note": "chase" }] }),
    );
    assert_eq!(line.kinds("human:bob", 49_999), Vec::<Kind>::new());
    let fired = line.inbox("human:bob", 50_000);
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].kind, Kind::Reminder);
    assert_eq!(fired[0].detail.as_deref(), Some("chase"));
    let later = line.inbox("human:bob", 900_000);
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].id, fired[0].id);
    assert_eq!(line.kinds("human:alice", 900_000), Vec::<Kind>::new());
}

#[test]
fn a_due_date_comes_due_then_overdue_for_open_work_only() {
    let mut line = Line::new();
    line.set(
        "human:bob",
        &json!({ "assignee": "human:bob", "dueDate": "1970-01-03" }),
    );
    assert_eq!(line.kinds("human:bob", DAY - 1), Vec::<Kind>::new());
    assert_eq!(line.kinds("human:bob", DAY), vec![Kind::DueSoon]);
    assert_eq!(line.kinds("human:bob", 3 * DAY), vec![Kind::Overdue]);
    line.set("human:bob", &json!({ "status": "done" }));
    assert_eq!(line.kinds("human:bob", 3 * DAY), Vec::<Kind>::new());
}

// An import makes each task whole, its status and assignee together.
#[test]
fn being_given_finished_work_is_not_news() {
    let mut line = Line::new();
    for (id, status) in [("t-000002", "done"), ("t-000003", "ready")] {
        line.send(
            "human:alice",
            json!({ "type": "create", "id": id, "fields": {
                "title": "Moved in", "status": status, "assignee": "human:bob",
            } }),
        );
    }
    let told = |line: &Line| -> Vec<String> {
        let all = line.inbox("human:bob", 0);
        all.into_iter().map(|n| n.task).collect()
    };
    assert_eq!(told(&line), ["t-000003"], "only the open one");

    // Assigned while open stays in the inbox once it is done.
    line.send(
        "human:bob",
        json!({ "type": "set", "id": "t-000003", "fields": { "status": "done" } }),
    );
    assert_eq!(told(&line), ["t-000003"]);
}

// E3, test first: settings decide which notifications produce a push.
#[test]
fn settings_decide_what_reaches_the_phone() {
    let mut line = Line::new();
    line.set("human:alice", &json!({ "assignee": "human:bob" }));
    line.comment("human:carol", "hi");
    let fresh = line.inbox("human:bob", 10_000);
    let (desktop, phone) = delivery::route(&Settings::default(), &fresh);
    assert_eq!(desktop.len(), 2);
    assert_eq!(
        phone.iter().map(|n| n.kind).collect::<Vec<_>>(),
        vec![Kind::Assigned]
    );
    let mut settings = Settings::default();
    settings.kinds.insert(
        Kind::Assigned,
        Channels {
            desktop: false,
            phone: false,
        },
    );
    settings.kinds.insert(
        Kind::Commented,
        Channels {
            desktop: true,
            phone: true,
        },
    );
    let (desktop, phone) = delivery::route(&settings, &fresh);
    assert_eq!(
        desktop.iter().map(|n| n.kind).collect::<Vec<_>>(),
        vec![Kind::Commented]
    );
    assert_eq!(
        phone.iter().map(|n| n.kind).collect::<Vec<_>>(),
        vec![Kind::Commented]
    );
}
