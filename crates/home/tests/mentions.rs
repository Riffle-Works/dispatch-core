//! Lane F2 of the Linear parity plan: mentions in Markdown, and the
//! backlinks they make.

use home::mentions::{Mention, Target, backlinks, parse};
use home::{Command, HomeRules};
use sequence::Sequencer;
use serde_json::json;

// F2, test first: mentions in Markdown, ignoring code spans and blocks.
#[test]
fn mentions_are_found_outside_code() {
    let text = "Ping @wyat and @bob.smith about DIS-123 and t-3f9a1c, see doc:launch-plan.\n\
                Not `@inline` nor `DIS-9`, nor ``t-ffffff ` tick``.\n\
                ```\n@fenced DIS-77\n```\n\
                ~~~ rust\nt-aaaaaa\n~~~\n\
                Mail me at a@b.io; (@carol) and @wyat again.";
    assert_eq!(
        parse(text),
        vec![
            Mention::Person("wyat".into()),
            Mention::Person("bob.smith".into()),
            Mention::Key {
                prefix: "DIS".into(),
                number: 123
            },
            Mention::Task("t-3f9a1c".into()),
            Mention::Doc("launch-plan".into()),
            Mention::Person("carol".into()),
        ]
    );
}

#[test]
fn words_that_only_look_like_mentions_are_not() {
    assert_eq!(
        parse("email x@y.z, isbn A-1x, t-12, keyDIS-4, @ alone, @Caps"),
        vec![]
    );
}

#[test]
fn a_task_shows_where_it_is_mentioned() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    let create = |id: &str, body: &str| Command::Create {
        id: id.into(),
        fields: serde_json::from_value(json!({ "title": id, "body": body })).unwrap(),
    };
    let mut n = 0;
    let mut send = |log: &mut Sequencer<HomeRules>, c: &Command| {
        n += 1;
        log.submit(&format!("c{n}"), "human:a", n, c).unwrap();
    };
    send(&mut log, &create("t-000001", "the target"));
    send(
        &mut log,
        &create("t-000002", "blocked by t-000001, cc @wyat"),
    );
    send(
        &mut log,
        &create("t-000003", "`t-000001` in code does not count"),
    );
    let target = Target::Task {
        id: "t-000001".into(),
        number: None,
    };
    let links = backlinks(log.state(), &target);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].task, "t-000002");
    assert_eq!(links[0].comment, None);
    let person = backlinks(log.state(), &Target::Person("wyat".into()));
    assert_eq!(person[0].task, "t-000002");
}

#[test]
fn a_long_text_parses_in_linear_time() {
    let line = "a`".repeat(20_000) + &"A".repeat(200_000) + " @wyat";
    let start = std::time::Instant::now();
    assert_eq!(parse(&line), vec![Mention::Person("wyat".into())]);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}
