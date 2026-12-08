//! Lane C of the Linear parity plan: the `person` collection (C1), roles
//! (C2) and private projects (C3), as pure rules over a project's line.

use home::collection::Why;
use home::people::{self, Role, Shut, Standing};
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
        "role": "owner",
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
    assert_eq!(bot.role, Role::Member);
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
        json!({ "handle": "wyat", "role": "boss" }),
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

// C2: once a directory has an owner or admin, only they manage it.
#[test]
fn only_an_owner_or_admin_changes_people_once_there_is_one() {
    let mut line = Line::new();
    // Nobody may make someone else the first owner.
    let ack = line.put_as("human:mallory", &wyat());
    assert_eq!(why(&ack), Some(Why::Conflict));
    // You may make yourself the first one.
    assert_eq!(why(&line.put_as("human:wyatsoule", &wyat())), None);
    // A member added by the owner may not add people or raise themselves.
    line.put_as("human:wyat", &json!({ "handle": "bob" }));
    let ack = line.put_as("human:bob", &json!({ "handle": "eve" }));
    assert_eq!(why(&ack), Some(Why::Conflict));
    let ack = line.op_as(
        "human:bob",
        "person",
        "bob",
        json!({ "op": "patch", "fields": { "role": "admin" } }),
    );
    assert_eq!(why(&ack), Some(Why::Conflict));
    // But may change their own name.
    let ack = line.op_as(
        "human:bob",
        "person",
        "bob",
        json!({ "op": "patch", "fields": { "name": "Bob B" } }),
    );
    assert_eq!(why(&ack), None);
    // An admin manages members but not owners.
    line.op_as(
        "human:wyat",
        "person",
        "bob",
        json!({ "op": "patch", "fields": { "role": "admin" } }),
    );
    assert_eq!(
        why(&line.put_as("human:bob", &json!({ "handle": "eve" }))),
        None
    );
    let ack = line.op_as("human:bob", "person", "wyat", json!({ "op": "remove" }));
    assert_eq!(why(&ack), Some(Why::Conflict));
}

#[test]
fn the_last_owner_or_admin_stays() {
    let mut line = Line::new();
    line.put_as("human:wyat", &wyat());
    let ack = line.op_as(
        "human:wyat",
        "person",
        "wyat",
        json!({ "op": "patch", "fields": { "role": "member" } }),
    );
    assert_eq!(why(&ack), Some(Why::Conflict));
    let ack = line.op_as("human:wyat", "person", "wyat", json!({ "op": "remove" }));
    assert_eq!(why(&ack), Some(Why::Conflict));
}

#[test]
fn standing_says_who_the_caller_is_here() {
    let mut line = Line::new();
    assert_eq!(
        people::standing(line.board(), "human:wyat"),
        Standing::NoDirectory
    );
    line.put_as("human:wyat", &wyat());
    line.put_as("human:wyat", &json!({ "handle": "gus", "role": "guest" }));
    assert_eq!(
        people::standing(line.board(), "human:wyat"),
        Standing::Member(Role::Owner)
    );
    assert_eq!(
        people::standing(line.board(), "human:gus"),
        Standing::Member(Role::Guest)
    );
    assert_eq!(
        people::standing(line.board(), "human:zed"),
        Standing::Outsider
    );
}

// C2 and C3, as a decision over values.
#[test]
fn who_is_admitted_to_a_project() {
    use Standing::{Member, NoDirectory, Outsider};
    // A member, guests included, reaches a project they are in.
    assert_eq!(
        people::admits(Member(Role::Guest), true, true, true),
        Ok(())
    );
    // A private project is shut to everyone not in it.
    assert_eq!(
        people::admits(Outsider, true, false, true),
        Err(Shut::Private)
    );
    // A guest reaches only the shared projects they were added to.
    assert_eq!(
        people::admits(Outsider, false, true, true),
        Err(Shut::Guest)
    );
    assert_eq!(
        people::admits(NoDirectory, false, true, true),
        Err(Shut::Guest)
    );
    // Their own projects, never shared, stay theirs.
    assert_eq!(people::admits(NoDirectory, false, true, false), Ok(()));
    // Everyone else reaches a project that is not private.
    assert_eq!(people::admits(Outsider, false, false, true), Ok(()));
    assert_eq!(people::admits(NoDirectory, false, false, true), Ok(()));
}

// C3: a project is private only while someone is in it to see it.
#[test]
fn a_project_turns_private_only_for_its_own_people() {
    let mut line = Line::new();
    let private = json!({ "op": "put", "value": { "private": true } });
    // Nobody in it yet: making it private would shut everyone out.
    assert_eq!(
        why(&line.op_as("human:wyat", "access", "project", private.clone())),
        Some(Why::Conflict)
    );
    line.put_as("human:wyat", &wyat());
    line.put_as("human:wyat", &json!({ "handle": "bob" }));
    // A member who is not an admin may not.
    assert_eq!(
        why(&line.op_as("human:bob", "access", "project", private.clone())),
        Some(Why::Conflict)
    );
    assert_eq!(
        why(&line.op_as("human:wyat", "access", "project", private)),
        None
    );
    assert!(people::is_private(line.board()));
    // The one item of `access` is `project`.
    let other = json!({ "op": "put", "value": { "private": false } });
    assert_eq!(
        why(&line.op_as("human:wyat", "access", "other", other)),
        Some(Why::Invalid)
    );
}

#[test]
fn nobody_claims_a_directory_that_already_lists_people() {
    let mut line = Line::new();
    line.put_as("human:bob", &json!({ "handle": "bob" }));
    let ack = line.put_as("human:eve", &json!({ "handle": "eve", "role": "owner" }));
    assert_eq!(why(&ack), Some(Why::Conflict));
    let ack = line.op_as(
        "human:bob",
        "person",
        "bob",
        json!({ "op": "patch", "fields": { "role": "owner" } }),
    );
    // Alone in it, bob is still setting it up.
    assert_eq!(why(&ack), None);
}
