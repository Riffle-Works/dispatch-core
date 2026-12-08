//! Lane F1 of the Linear parity plan: comment threads as a collection.

use home::collection::Why;
use home::comments::{self, COMMENT};
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::{Value, json};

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
            "human:a",
            &Command::Create {
                id: "t-000001".into(),
                fields: serde_json::from_value(json!({ "title": "x" })).unwrap(),
            },
        );
        line
    }

    fn send(&mut self, actor: &str, command: &Command) -> Ack {
        self.n += 1;
        self.log
            .submit(&format!("c{}", self.n), actor, 1_000 + self.n, command)
            .unwrap()
            .ack
    }

    fn op(&mut self, actor: &str, id: &str, op: Value) -> Option<Why> {
        let ack = self.send(
            actor,
            &Command::Collection {
                kind: COMMENT.into(),
                id: id.into(),
                op,
            },
        );
        match ack {
            Ack::Applied { .. } => None,
            Ack::Refused(Refusal::Collection { cause, .. }) => Some(cause),
            other => panic!("{other:?}"),
        }
    }

    fn add(&mut self, actor: &str, id: &str, body: &str, reply_to: Option<&str>) -> Option<Why> {
        self.op(
            actor,
            id,
            json!({ "op": "add", "task": "t-000001", "body": body, "replyTo": reply_to }),
        )
    }
}

// F1, test first: a thread of replies is ordered and survives an edit.
#[test]
fn a_thread_is_ordered_and_survives_an_edit() {
    let mut line = Line::new();
    assert_eq!(line.add("human:a", "cm-1", "first", None), None);
    assert_eq!(line.add("human:b", "cm-2", "a reply", Some("cm-1")), None);
    assert_eq!(line.add("human:a", "cm-3", "second root", None), None);
    // A reply to a reply joins the root's thread.
    assert_eq!(line.add("human:c", "cm-4", "another", Some("cm-2")), None);
    assert_eq!(
        line.op(
            "human:b",
            "cm-2",
            json!({ "op": "edit", "body": "a better reply" })
        ),
        None
    );
    let threads = comments::threads(line.log.state(), "t-000001");
    let shape: Vec<(String, Vec<String>)> = threads
        .iter()
        .map(|t| {
            (
                t.root.id.clone(),
                t.replies.iter().map(|r| r.id.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("cm-1".into(), vec!["cm-2".into(), "cm-4".into()]),
            ("cm-3".into(), vec![]),
        ]
    );
    let reply = &threads[0].replies[0].comment;
    assert_eq!(reply.body, "a better reply");
    assert!(reply.edited);
    assert_eq!(
        threads[0].replies[1].comment.reply_to.as_deref(),
        Some("cm-1")
    );
}

#[test]
fn only_the_author_edits_or_deletes_and_a_delete_keeps_the_thread() {
    let mut line = Line::new();
    line.add("human:a", "cm-1", "root", None);
    line.add("human:b", "cm-2", "reply", Some("cm-1"));
    let edit = json!({ "op": "edit", "body": "mine now" });
    assert_eq!(line.op("human:b", "cm-1", edit), Some(Why::Conflict));
    assert_eq!(
        line.op("human:b", "cm-1", json!({ "op": "delete" })),
        Some(Why::Conflict)
    );
    assert_eq!(line.op("human:a", "cm-1", json!({ "op": "delete" })), None);
    let threads = comments::threads(line.log.state(), "t-000001");
    assert!(threads[0].root.comment.deleted);
    assert_eq!(threads[0].root.comment.body, "");
    assert_eq!(threads[0].replies.len(), 1);
    // A deleted comment takes no edits and no new replies.
    let edit = json!({ "op": "edit", "body": "back" });
    assert_eq!(line.op("human:a", "cm-1", edit), Some(Why::Conflict));
    assert_eq!(
        line.add("human:c", "cm-3", "late", Some("cm-1")),
        Some(Why::Conflict)
    );
}

#[test]
fn a_thread_is_resolved_at_its_root() {
    let mut line = Line::new();
    line.add("human:a", "cm-1", "root", None);
    line.add("human:b", "cm-2", "reply", Some("cm-1"));
    let resolve = json!({ "op": "resolve", "resolved": true });
    assert_eq!(
        line.op("human:b", "cm-2", resolve.clone()),
        Some(Why::Invalid)
    );
    assert_eq!(line.op("human:b", "cm-1", resolve), None);
    assert!(
        comments::threads(line.log.state(), "t-000001")[0]
            .root
            .comment
            .resolved
    );
}

#[test]
fn a_comment_is_checked() {
    let mut line = Line::new();
    assert_eq!(line.add("human:a", "cm-1", "  ", None), Some(Why::Invalid));
    let elsewhere = json!({ "op": "add", "task": "t-nope", "body": "x" });
    assert_eq!(line.op("human:a", "cm-1", elsewhere), Some(Why::NotFound));
    assert_eq!(
        line.add("human:a", "cm-1", "x", Some("cm-9")),
        Some(Why::NotFound)
    );
    line.add("human:a", "cm-1", "x", None);
    assert_eq!(
        line.add("human:a", "cm-1", "again", None),
        Some(Why::Conflict)
    );
}

fn toggle(line: &mut Line, actor: &str, target: &str, emoji: &str) -> Option<Why> {
    let ack = line.send(
        actor,
        &Command::Collection {
            kind: comments::REACTION.into(),
            id: target.into(),
            op: json!({ "op": "toggle", "emoji": emoji }),
        },
    );
    match ack {
        Ack::Applied { .. } => None,
        Ack::Refused(Refusal::Collection { cause, .. }) => Some(cause),
        other => panic!("{other:?}"),
    }
}

// F3, test first: toggling twice removes the reaction.
#[test]
fn toggling_a_reaction_twice_removes_it() {
    let mut line = Line::new();
    line.add("human:a", "cm-1", "root", None);
    assert_eq!(toggle(&mut line, "human:a", "comment:cm-1", "👍"), None);
    assert_eq!(toggle(&mut line, "human:b", "comment:cm-1", "👍"), None);
    assert_eq!(toggle(&mut line, "human:b", "task:t-000001", "🎉"), None);
    let on = comments::reactions(line.log.state(), "comment:cm-1");
    assert_eq!(on["👍"], vec!["human:a".to_owned(), "human:b".to_owned()]);
    assert_eq!(toggle(&mut line, "human:a", "comment:cm-1", "👍"), None);
    assert_eq!(toggle(&mut line, "human:b", "comment:cm-1", "👍"), None);
    assert!(comments::reactions(line.log.state(), "comment:cm-1").is_empty());
    assert_eq!(
        comments::reactions(line.log.state(), "task:t-000001")["🎉"],
        vec!["human:b".to_owned()]
    );
}

#[test]
fn a_reaction_needs_a_target_and_an_emoji() {
    let mut line = Line::new();
    assert_eq!(
        toggle(&mut line, "human:a", "comment:cm-9", "👍"),
        Some(Why::NotFound)
    );
    assert_eq!(
        toggle(&mut line, "human:a", "task:t-nope", "👍"),
        Some(Why::NotFound)
    );
    assert_eq!(
        toggle(&mut line, "human:a", "doc:x", "👍"),
        Some(Why::Invalid)
    );
    assert_eq!(
        toggle(&mut line, "human:a", "task:t-000001", "two words"),
        Some(Why::Invalid)
    );
    assert_eq!(
        toggle(&mut line, "human:a", "task:t-000001", ""),
        Some(Why::Invalid)
    );
}
