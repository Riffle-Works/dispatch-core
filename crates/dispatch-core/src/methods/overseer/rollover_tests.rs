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

fn conversation(tokens: u64, window: Option<u64>) -> Conversation {
    let mut c = Conversation::new("claude", None, Scope::Main);
    c.id = "o-1".into();
    c.context_tokens = tokens;
    c.context_window = window;
    c
}

#[test]
fn the_limit_follows_the_models_window_and_is_safe_for_an_unknown_one() {
    assert_eq!(limit(Some(1_000_000)), 750_000);
    assert_eq!(limit(Some(400_000)), 300_000);
    assert_eq!(limit(None), 150_000);
    assert_eq!(limit(Some(0)), 150_000, "a window of none is unknown");
    assert!(!due(&conversation(149_999, None)));
    assert!(due(&conversation(150_000, None)));
    assert!(!due(&conversation(160_000, Some(1_000_000))));
    assert!(due(&conversation(750_000, Some(1_000_000))));
}

#[test]
fn a_recap_keeps_recent_lines_whole_and_says_how_many_it_left_out() {
    let long = format!("{}the very end", "agreed. ".repeat(600));
    let mut lines: Vec<Line> = (0..40)
        .map(|n| line(n, "user", &format!("old {n} {}", "x".repeat(1000))))
        .collect();
    lines.push(line(40, "assistant", &long));
    lines.push(line(41, "tool", "overseer.stuck"));
    lines.push(line(42, "user", "go on"));
    let mut unheard = line(43, "user", "not heard yet");
    unheard.delivered = false;
    lines.push(unheard);
    let text = recap(&lines, "STILL OPEN");
    assert!(
        text.contains(&format!("You: {long}\nPerson: go on")),
        "a long recent reply is whole: {text}"
    );
    assert!(text.contains("STILL OPEN"));
    assert!(!text.contains("overseer.stuck"), "tool lines are left out");
    assert!(!text.contains("not heard yet"), "the turn says it itself");
    assert!(text.contains("old 39 ") && !text.contains("old 3 "));
    let kept = text.matches("Person: old").count();
    assert!(
        text.contains(&format!("({} earlier lines are left out.)", 40 - kept)),
        "{text}"
    );
    assert!(text.chars().count() < RECAP_CHARS + 400);
}

#[test]
fn only_a_line_longer_than_the_whole_recap_is_cut_and_it_says_so() {
    let text = recap(&[line(1, "user", &"é".repeat(RECAP_CHARS + 92))], "");
    assert!(
        text.ends_with("é… (100 more characters left out)"),
        "{}",
        &text[text.len() - 80..]
    );
    let none = recap(&[], "");
    assert!(none.ends_with("Its most recent lines:"), "{none}");
}

fn tables() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE overseer_grants (kind TEXT PRIMARY KEY, until_ms INTEGER NOT NULL,
         by TEXT NOT NULL, conversation TEXT);",
    )
    .unwrap();
    conn.execute_batch(super::super::policy_api::MIGRATIONS[0].sql)
        .unwrap();
    conn
}

fn grant(conn: &Connection, kind: &str, minutes: i64, conversation: Option<&str>) {
    conn.execute(
        "INSERT INTO overseer_grants VALUES (?1, ?2, 'human:me', ?3)",
        (kind, kernel::now_ms() + minutes * 60_000, conversation),
    )
    .unwrap();
}

#[test]
fn only_grants_that_ended_and_now_ask_again_are_named() {
    let conn = tables();
    let c = conversation(0, None);
    assert_eq!(notice(&end_grants(&conn, &c, &[]).unwrap()), None);
    grant(&conn, "dispatch", 60, Some("o-1"));
    // The policy lets the Overseer requeue without asking.
    grant(&conn, "requeue", 60, Some("o-1"));
    // These ask whatever is granted, and the next was over already.
    grant(&conn, "merge", 60, Some("o-1"));
    grant(&conn, "move-run", 60, Some("o-1"));
    grant(&conn, "clean-worktrees", -1, Some("o-1"));
    // Another conversation's, and a standing one.
    grant(&conn, "add-project", 60, Some("o-2"));
    grant(&conn, "send-back", 60, None);
    let approved = ["WebFetch".to_owned(), "mcp__linear__get_issue".to_owned()];
    let again = end_grants(&conn, &c, &approved).unwrap();
    assert_eq!(
        notice(&again).as_deref(),
        Some(
            "The Overseer will ask you again before it starts a run, uses WebFetch or uses \
             linear get_issue."
        )
    );
    assert_eq!(
        notice(&end_grants(&conn, &c, &[]).unwrap()),
        None,
        "said once"
    );
    let left: i64 = conn
        .query_row("SELECT count(*) FROM overseer_grants", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 2, "the others stay");
}

#[test]
fn a_grant_a_standing_one_still_covers_is_not_named() {
    let conn = tables();
    grant(&conn, "dispatch", 60, Some("o-1"));
    grant(&conn, "approach", 60, None);
    let again = end_grants(&conn, &conversation(0, None), &[]).unwrap();
    assert_eq!(again, Vec::<String>::new());
}
