//! `task.search` ranking over a seeded board: a key or id typed exactly is
//! first, then title words, then body, then comments.

use home::model::{Fields, StatusModel, defaults};
use home::search::{EXACT, Matched, Terms, tasks};
use home::{Command, HomeRules};
use sequence::Sequencer;
use serde_json::json;

const NOW: i64 = 1_794_416_400_000;

fn seeded() -> Sequencer<HomeRules> {
    let rows = [
        ("t-1", json!({ "title": "Fix login bug", "number": 12 })),
        ("t-2", json!({ "title": "Login page polish" })),
        (
            "t-3",
            json!({ "title": "Docs", "body": "Explains the login flow." }),
        ),
        ("t-4", json!({ "title": "Refactor" })),
        ("t-5", json!({ "title": "Blogging" })),
        (
            "t-6",
            json!({ "title": "Fix login bug", "archivedAt": "2026-01-01T00:00:00Z" }),
        ),
    ];
    let mut log = Sequencer::<HomeRules>::in_memory().unwrap();
    for (n, (id, given)) in rows.iter().enumerate() {
        let mut fields: Fields = defaults(&StatusModel::default());
        fields.extend(serde_json::from_value::<Fields>(given.clone()).unwrap());
        let command = Command::Create {
            id: (*id).into(),
            fields,
        };
        log.submit(&format!("c{n}"), "human:w", NOW, &command)
            .unwrap();
    }
    let comment = Command::Append {
        id: "t-4".into(),
        kind: "comment".into(),
        entry: json!("login retries are flaky"),
    };
    log.submit("c-comment", "human:w", NOW, &comment).unwrap();
    log
}

fn found(q: &str, archived: bool) -> Vec<String> {
    tasks(seeded().state(), &Terms::new(q), archived)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

#[test]
fn title_words_rank_above_body_above_comments() {
    assert_eq!(found("login", false), ["t-1", "t-2", "t-3", "t-4"]);
    let ranked = tasks(seeded().state(), &Terms::new("login"), false);
    let at: Vec<Matched> = ranked.iter().map(|(_, s)| s.matched).collect();
    assert_eq!(
        at,
        [
            Matched::Title,
            Matched::Title,
            Matched::Body,
            Matched::Comment
        ]
    );
}

#[test]
fn a_key_typed_exactly_is_first() {
    for q in ["DIS-12", "#12", "12"] {
        let ranked = tasks(seeded().state(), &Terms::new(q), false);
        assert_eq!(ranked[0].0, "t-1", "{q}");
        assert_eq!(ranked[0].1.score, EXACT);
        assert_eq!(ranked[0].1.matched, Matched::Key);
    }
    assert_eq!(found("t-3", false)[0], "t-3");
}

#[test]
fn the_whole_title_beats_scattered_words() {
    let ranked = tasks(seeded().state(), &Terms::new("fix login bug"), false);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].1.score, 10 * 3 + 15 + 30);
}

#[test]
fn a_word_starting_a_title_word_beats_one_inside_it() {
    assert_eq!(found("log", false), ["t-1", "t-2", "t-5", "t-3", "t-4"]);
}

#[test]
fn every_word_must_appear_and_archived_tasks_only_when_asked() {
    assert_eq!(found("login nowhere", false), Vec::<String>::new());
    assert_eq!(found("", false), Vec::<String>::new());
    assert_eq!(found("fix login bug", true), ["t-1", "t-6"]);
}
