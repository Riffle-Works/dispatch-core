//! Lane C of the Linear parity plan: the `person` collection (C1), as pure
//! rules over a project's line.

use home::collection::Why;
use home::people;
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::{Value, json};

struct Line {
    log: Sequencer<HomeRules>,
    n: i64,
}

impl Line {
    fn new() -> Line {
        Line {
            log: Sequencer::in_memory().unwrap(),
            n: 0,
        }
    }

    fn op_as(&mut self, actor: &str, kind: &str, id: &str, op: Value) -> Ack {
        self.n += 1;
        let command = Command::Collection {
            kind: kind.into(),
            id: id.into(),
            op,
        };
        self.log
            .submit(&format!("c{}", self.n), actor, 1_000 + self.n, &command)
            .unwrap()
            .ack
    }

    fn put_as(&mut self, actor: &str, value: &Value) -> Ack {
        let id = value["handle"].as_str().unwrap().to_owned();
        self.op_as(actor, "person", &id, json!({ "op": "put", "value": value }))
    }

    fn board(&self) -> &home::Board {
        self.log.state()
    }
}

fn why(ack: &Ack) -> Option<Why> {
    match ack {
        Ack::Refused(Refusal::Collection { cause, .. }) => Some(*cause),
        Ack::Applied { .. } => None,
        other => panic!("not a collection ack: {other:?}"),
    }
}

fn wyat() -> Value {
    json!({
        "handle": "wyat",
        "name": "Wyat Soule",
        "email": "wyat@example.com",
        "github": "wsoule",
        "linear": "lin-user-1",
        "aliases": ["human:wyatsoule"],
    })
}

// C1, test first: `human:wyat`, `@wyat`, a GitHub login and `me` all name
// the same person.
#[test]
fn every_name_of_a_person_resolves_to_them() {
    let mut line = Line::new();
    assert_eq!(why(&line.put_as("human:wyat", &wyat())), None);
    let board = line.board();
    for who in [
        "wyat",
        "@wyat",
        "human:wyat",
        "human:wyatsoule",
        "wsoule",
        "WSoule",
        "wyat@example.com",
        "lin-user-1",
    ] {
        let found = people::find(board, who).map(|(id, _)| id);
        assert_eq!(found.as_deref(), Some("wyat"), "{who}");
    }
    let me = people::me(board, "human:wyatsoule").map(|(id, _)| id);
    assert_eq!(me.as_deref(), Some("wyat"));
    assert_eq!(
        people::me(board, "human:wyat").map(|(id, _)| id).as_deref(),
        Some("wyat")
    );
    assert!(people::find(board, "nobody").is_none());
    assert!(people::me(board, "human:someone").is_none());
}

#[test]
fn a_person_is_stored_with_its_defaults() {
    let mut line = Line::new();
    line.put_as("human:x", &json!({ "handle": "bot", "kind": "agent" }));
    let (_, bot) = people::find(line.board(), "bot").unwrap();
    assert_eq!(bot.kind, people::PersonKind::Agent);
    assert_eq!(
        people::find(line.board(), "agent:bot").map(|(id, _)| id),
        Some("bot".into())
    );
}

#[test]
fn a_person_is_checked_before_it_is_stored() {
    let mut line = Line::new();
    let bad = [
        json!({ "handle": "Has Space" }),
        json!({ "handle": "wyat", "email": "not-an-email" }),
        json!({ "handle": "wyat", "unknown": 1 }),
        json!({ "handle": "wyat", "name": "two\nlines" }),
        json!({ "handle": "wyat", "avatar": "javascript:alert(1)" }),
    ];
    for value in bad {
        let ack = line.op_as(
            "human:a",
            "person",
            "wyat",
            json!({ "op": "put", "value": value }),
        );
        assert_eq!(why(&ack), Some(Why::Invalid), "{value}");
    }
    // The id is the handle.
    let ack = line.op_as(
        "human:a",
        "person",
        "other",
        json!({ "op": "put", "value": { "handle": "wyat" } }),
    );
    assert_eq!(why(&ack), Some(Why::Invalid));
}

#[test]
fn two_people_never_share_an_email_login_alias_or_device() {
    let mut line = Line::new();
    line.put_as(
        "human:a",
        &json!({ "handle": "a", "email": "a@x.io", "github": "aa", "devices": ["d-1"] }),
    );
    for value in [
        json!({ "handle": "b", "email": "A@X.io" }),
        json!({ "handle": "b", "github": "AA" }),
        json!({ "handle": "b", "devices": ["d-1"] }),
        json!({ "handle": "b", "aliases": ["human:a"] }),
    ] {
        assert_eq!(
            why(&line.put_as("human:a", &value)),
            Some(Why::Conflict),
            "{value}"
        );
    }
}
