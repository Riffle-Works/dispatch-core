use super::*;

fn line(n: u64, role: &str, text: &str) -> Line {
    Line {
        n,
        role: role.into(),
        text: text.into(),
        delivered: true,
        at_ms: 0,
        refs: None,
        dismissed: false,
        attachments: Vec::new(),
        replies: Vec::new(),
    }
}

fn ns(h: &History) -> Vec<u64> {
    h.messages.iter().map(|m| m.n).collect()
}

#[test]
fn a_search_finds_every_word_in_any_order_latest_first_and_whole() {
    let long = format!("Ship on TUESDAY, {} not Monday", "x".repeat(5_000));
    let lines = [
        line(1, "user", &long),
        line(2, "tool", "ship tuesday"),
        line(3, "assistant", "Tuesday works"),
        line(4, "report", "tuesday: ship failed"),
    ];
    let search = |text: &str| HistoryParams {
        text: Some(text.into()),
        ..HistoryParams::default()
    };
    let got = find(&lines, &search("tuesday ship"));
    assert_eq!(ns(&got), [4, 1], "a tool call is not a message");
    assert_eq!(got.messages[1].text, long);
    assert_eq!(got.messages[1].who, "person");
    assert_eq!(got.messages[0].who, "report", "data is not the person's");
    assert_eq!(find(&lines, &search("wednesday")).count, 0);
}

#[test]
fn messages_read_in_order_from_any_place_and_say_where_to_go_on() {
    let lines: Vec<Line> = (1..=60)
        .map(|n| line(n, "user", &format!("m{n}")))
        .collect();
    let first = find(&lines, &HistoryParams::default());
    assert_eq!((first.messages.len(), first.next), (20, Some(21)));
    assert_eq!(first.count, 60);
    let rest = find(
        &lines,
        &HistoryParams {
            from: Some(55),
            limit: Some(500),
            ..HistoryParams::default()
        },
    );
    assert_eq!((ns(&rest).first(), rest.messages.len()), (Some(&55), 6));
    assert_eq!(rest.next, None);
}

#[test]
fn a_message_too_long_for_one_answer_is_read_in_pieces_with_nothing_lost() {
    let long: String = (0..ANSWER_CHARS + 10)
        .map(|n| char::from(b'a' + u8::try_from(n % 26).unwrap()))
        .collect();
    let lines = [line(1, "user", &long), line(2, "user", "after")];
    let first = find(&lines, &HistoryParams::default());
    assert_eq!(ns(&first), [1]);
    assert_eq!(first.next, Some(2), "the next has no room");
    let at = first.messages[0].cut.unwrap();
    let rest = find(
        &lines,
        &HistoryParams {
            from: Some(1),
            skip: Some(at),
            ..HistoryParams::default()
        },
    );
    assert_eq!(
        format!("{}{}", first.messages[0].text, rest.messages[0].text),
        long
    );
    assert_eq!(rest.messages[0].cut, None);
    assert_eq!(ns(&rest), [1, 2]);
}

#[test]
fn what_is_summarized_is_every_message_whole_and_nothing_after_the_last() {
    let big = "y".repeat(STRETCH_CHARS - 100);
    let lines = [
        line(1, "user", "first"),
        line(2, "assistant", &big),
        line(3, "tool", "no"),
        line(4, "user", &"z".repeat(200)),
        line(5, "user", "new"),
    ];
    let got = stretches(&lines, 4);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], format!("Person (1): first\nYou (2): {big}"));
    assert!(got[1].starts_with("Person (4): zzz") && !got[1].contains("new"));
}
