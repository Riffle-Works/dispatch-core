//! `task.query`'s language over a seeded board: every filter in Linear's
//! filter menu, the words form, sorting, grouping with counts, and CSV.

use home::model::{Fields, StatusModel, defaults};
use home::query::{self, Filter, Query, Scope};
use home::{Command, HomeRules};
use sequence::Sequencer;
use serde_json::{Value, json};

/// 2026-11-11T17:00:00Z.
const NOW: i64 = 1_794_416_400_000;
const ME: &str = "human:wyat";

fn seeded() -> Sequencer<HomeRules> {
    let tasks = [
        (
            "t-a",
            json!({ "title": "Fix login bug", "status": "working", "priority": "urgent",
                    "assignee": ME, "labels": ["bug", "auth"], "dueDate": "2026-11-13",
                    "estimate": 3, "sortOrder": 2 }),
        ),
        (
            "t-b",
            json!({ "title": "Write docs", "status": "ready", "priority": "low",
                    "labels": ["docs"], "blockedBy": ["t-a"], "sortOrder": 1 }),
        ),
        (
            "t-c",
            json!({ "title": "Ship release", "status": "landed", "priority": "high",
                    "assignee": "human:ana", "dueDate": "2026-11-01" }),
        ),
        (
            "t-d",
            json!({ "title": "Login page polish", "status": "draft", "parent": "t-a",
                    "body": "Mentions OAuth, twice." }),
        ),
        (
            "e-m",
            json!({ "title": "Q4", "kind": "milestone", "status": "ready" }),
        ),
        (
            "t-e",
            json!({ "title": "Archived thing", "status": "ready",
                    "archivedAt": "2026-10-01T00:00:00Z" }),
        ),
        (
            "t-f",
            json!({ "title": "Under the milestone", "status": "review", "milestone": "e-m",
                    "priority": "medium", "estimate": 5 }),
        ),
        (
            "t-g",
            json!({ "title": "Dropped follow-up", "status": "dropped", "blockedBy": ["t-c"] }),
        ),
    ];
    let mut log = Sequencer::<HomeRules>::in_memory().unwrap();
    for (n, (id, given)) in tasks.iter().enumerate() {
        let mut fields: Fields = defaults(&StatusModel::default());
        fields.extend(serde_json::from_value::<Fields>(given.clone()).unwrap());
        let command = Command::Create {
            id: (*id).into(),
            fields,
        };
        log.submit(&format!("c{n}"), ME, NOW, &command).unwrap();
    }
    let comment = Command::Append {
        id: "t-f".into(),
        kind: "comment".into(),
        entry: json!("needs a retry loop"),
    };
    log.submit("c-comment", ME, NOW, &comment).unwrap();
    log
}

/// The ids `query` finds on the seeded board, in order.
fn run(query: &Query) -> Vec<String> {
    arranged(query, None)
        .hits
        .into_iter()
        .map(|h| h.id)
        .collect()
}

fn arranged(query: &Query, limit: Option<usize>) -> query::Arranged {
    let log = seeded();
    let model = StatusModel::default();
    let filter = query.compile().unwrap();
    let scope = Scope::new("p", log.state(), &model, ME, NOW);
    let hits = query::matching(&filter, &scope);
    let statuses: Vec<String> = model.names().iter().map(|s| (*s).to_owned()).collect();
    query::arrange(query, hits, &statuses, limit)
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn filter(f: Value) -> Query {
    Query {
        filter: Some(serde_json::from_value::<Filter>(f).unwrap()),
        ..Query::default()
    }
}

fn words(q: &str) -> Query {
    Query {
        q: Some(q.into()),
        ..Query::default()
    }
}

#[test]
fn every_filter_in_linears_menu_has_an_equivalent() {
    let cases: &[(Value, &[&str])] = &[
        (
            json!({"field": "status", "op": "is", "value": "working"}),
            &["t-a"],
        ),
        (
            json!({"field": "status", "op": "isNot", "value": "ready"}),
            &["t-a", "t-c", "t-d", "t-f", "t-g"],
        ),
        (
            json!({"field": "statusType", "op": "anyOf", "value": ["completed", "canceled"]}),
            &["t-c", "t-g"],
        ),
        (
            json!({"field": "assignee", "op": "is", "value": "me"}),
            &["t-a"],
        ),
        (
            json!({"field": "assignee", "op": "notEmpty"}),
            &["t-a", "t-c"],
        ),
        (
            json!({"field": "labels", "op": "anyOf", "value": ["bug", "docs"]}),
            &["t-a", "t-b"],
        ),
        (
            json!({"field": "labels", "op": "allOf", "value": ["bug", "auth"]}),
            &["t-a"],
        ),
        (
            json!({"field": "labels", "op": "noneOf", "value": ["bug"]}),
            &["e-m", "t-b", "t-c", "t-d", "t-f", "t-g"],
        ),
        (
            json!({"field": "labels", "op": "empty"}),
            &["e-m", "t-c", "t-d", "t-f", "t-g"],
        ),
        (
            json!({"field": "priority", "op": "anyOf", "value": ["urgent", "high"]}),
            &["t-a", "t-c"],
        ),
        (
            json!({"field": "priority", "op": "empty"}),
            &["e-m", "t-d", "t-g"],
        ),
        (
            json!({"field": "dueDate", "op": "lt", "value": "+7d"}),
            &["t-a", "t-c"],
        ),
        (
            json!({"field": "dueDate", "op": "lt", "value": "today"}),
            &["t-c"],
        ),
        (
            json!({"field": "dueDate", "op": "between", "value": ["today", "+1w"]}),
            &["t-a"],
        ),
        (
            json!({"field": "dueDate", "op": "gte", "value": "2026-11-13"}),
            &["t-a"],
        ),
        (
            json!({"field": "created", "op": "gte", "value": "-1d"}),
            &["e-m", "t-a", "t-b", "t-c", "t-d", "t-f", "t-g"],
        ),
        (
            json!({"field": "estimate", "op": "gte", "value": 3}),
            &["t-a", "t-f"],
        ),
        (
            json!({"field": "estimate", "op": "lt", "value": "4"}),
            &["t-a"],
        ),
    ];
    check(cases);
}

#[test]
fn relations_content_and_groups_of_conditions_filter_too() {
    let cases: &[(Value, &[&str])] = &[
        (
            json!({"field": "blocked", "op": "is", "value": true}),
            &["t-b"],
        ),
        (
            json!({"field": "blocking", "op": "is", "value": true}),
            &["t-a"],
        ),
        (
            json!({"field": "blockedBy", "op": "is", "value": "t-a"}),
            &["t-b"],
        ),
        (
            json!({"field": "hasSubIssues", "op": "is", "value": true}),
            &["t-a"],
        ),
        (
            json!({"field": "parent", "op": "is", "value": "t-a"}),
            &["t-d"],
        ),
        (
            json!({"field": "ancestors", "op": "is", "value": "e-m"}),
            &["t-f"],
        ),
        (json!({"field": "milestone", "op": "notEmpty"}), &["t-f"]),
        (
            json!({"field": "kind", "op": "is", "value": "milestone"}),
            &["e-m"],
        ),
        (
            json!({"field": "content", "op": "contains", "value": "oauth"}),
            &["t-d"],
        ),
        (
            json!({"field": "content", "op": "contains", "value": "retry loop"}),
            &["t-f"],
        ),
        (
            json!({"field": "content", "op": "contains", "value": "login"}),
            &["t-a", "t-d"],
        ),
        (
            json!({"field": "title", "op": "notContains", "value": "e"}),
            &["e-m", "t-a"],
        ),
        (
            json!({"field": "creator", "op": "empty"}),
            &["e-m", "t-a", "t-b", "t-c", "t-d", "t-f", "t-g"],
        ),
        (
            json!({"or": [{"field": "priority", "op": "is", "value": "urgent"},
                       {"field": "labels", "op": "is", "value": "docs"}]}),
            &["t-a", "t-b"],
        ),
        (
            json!({"and": [{"field": "kind", "op": "is", "value": "task"},
                        {"not": {"field": "statusType", "op": "is", "value": "started"}}]}),
            &["t-b", "t-c", "t-d", "t-g"],
        ),
    ];
    check(cases);
}

fn check(cases: &[(Value, &[&str])]) {
    for (f, want) in cases {
        let got = sorted(run(&filter(f.clone())));
        assert_eq!(got, *want, "filter {f}");
    }
}

#[test]
fn archived_tasks_are_left_out_unless_asked_for() {
    let ready = json!({"field": "status", "op": "is", "value": "ready"});
    assert_eq!(sorted(run(&filter(ready.clone()))), ["e-m", "t-b"]);
    let with = Query {
        archived: true,
        ..filter(ready)
    };
    assert_eq!(sorted(run(&with)), ["e-m", "t-b", "t-e"]);
}

#[test]
fn the_words_form_writes_the_same_filters() {
    let cases: &[(&str, &[&str])] = &[
        ("assignee:me", &["t-a"]),
        ("priority:urgent,high", &["t-a", "t-c"]),
        ("-label:bug is:open login", &["t-d"]),
        ("due<+7d", &["t-a", "t-c"]),
        ("has:dueDate -is:done", &["t-a"]),
        ("no:assignee type:started", &["t-f"]),
        ("is:blocked", &["t-b"]),
        ("is:parent", &["t-a"]),
        ("under:e-m", &["t-f"]),
        ("estimate>=3 estimate<=4", &["t-a"]),
        ("\"retry loop\"", &["t-f"]),
        ("status:\"in review\"", &["t-f"]),
    ];
    for (q, want) in cases {
        assert_eq!(sorted(run(&words(q))), *want, "q {q}");
    }
    let both = Query {
        q: Some("is:open".into()),
        ..filter(json!({"field": "kind", "op": "is", "value": "milestone"}))
    };
    assert_eq!(run(&both), ["e-m"]);
}

#[test]
fn bad_filters_are_refused_not_matched_against_nothing() {
    let refused = |q: Query| q.compile().unwrap_err();
    assert!(
        refused(filter(json!({"field": "colour", "op": "is", "value": "x"}))).contains("colour")
    );
    assert!(
        refused(filter(
            json!({"field": "labels", "op": "anyOf", "value": "bug"})
        ))
        .contains("list")
    );
    assert!(
        refused(filter(
            json!({"field": "dueDate", "op": "between", "value": ["today"]})
        ))
        .contains("two")
    );
    assert!(refused(words("is:sleepy")).contains("sleepy"));
    assert!(refused(words("\"open")).contains("quote"));
    assert!(
        refused(Query {
            group: Some("content".into()),
            ..Query::default()
        })
        .contains("content")
    );
    assert!(serde_json::from_value::<Query>(json!({"filter": {}, "nope": 1})).is_err());
}

#[test]
fn sorting_puts_urgent_first_and_empty_values_last_either_way() {
    let by = |field: &str, dir: &str| Query {
        q: Some("kind:task".into()),
        sort: vec![serde_json::from_value(json!({"field": field, "dir": dir})).unwrap()],
        ..Query::default()
    };
    assert_eq!(
        run(&by("priority", "asc")),
        ["t-a", "t-c", "t-f", "t-b", "t-d", "t-g"]
    );
    assert_eq!(run(&by("dueDate", "asc"))[..2], ["t-c", "t-a"]);
    assert_eq!(run(&by("dueDate", "desc"))[..2], ["t-a", "t-c"]);
    assert_eq!(
        run(&by("status", "asc")),
        ["t-d", "t-b", "t-a", "t-f", "t-c", "t-g"]
    );
    // No sort: manual order first, then the rest.
    assert_eq!(run(&words("kind:task"))[..2], ["t-b", "t-a"]);
}

#[test]
fn groups_follow_the_projects_status_order_with_counts() {
    let q = Query {
        q: Some("kind:task".into()),
        sort: vec![serde_json::from_value(json!({"field": "priority"})).unwrap()],
        group: Some("status".into()),
        ..Query::default()
    };
    let a = arranged(&q, None);
    let keys: Vec<_> = a
        .groups
        .iter()
        .map(|g| (g.key.clone().unwrap(), g.count))
        .collect();
    assert_eq!(
        keys,
        [
            ("draft", 1),
            ("ready", 1),
            ("working", 1),
            ("review", 1),
            ("landed", 1),
            ("dropped", 1)
        ]
        .map(|(k, n)| (k.to_owned(), n))
    );
    let empty = Query {
        empty_groups: true,
        ..q
    };
    let a = arranged(&empty, None);
    assert_eq!(a.groups.len(), 7);
    assert_eq!(a.groups[4].key.as_deref(), Some("landing"));
    assert_eq!(a.groups[4].count, 0);
}

#[test]
fn a_task_with_two_labels_is_in_both_groups_and_none_comes_last() {
    let q = Query {
        q: Some("kind:task".into()),
        group: Some("labels".into()),
        sub_group: Some("priority".into()),
        ..Query::default()
    };
    let a = arranged(&q, None);
    let keys: Vec<_> = a.groups.iter().map(|g| (g.key.clone(), g.count)).collect();
    assert_eq!(
        keys,
        [
            (Some("auth".into()), 1),
            (Some("bug".into()), 1),
            (Some("docs".into()), 1),
            (None, 4)
        ]
    );
    let none = &a.groups[3];
    let subs: Vec<_> = none
        .sub_groups
        .iter()
        .map(|g| (g.key.clone().unwrap(), g.count))
        .collect();
    assert_eq!(
        subs,
        [
            ("high".to_owned(), 1),
            ("medium".into(), 1),
            ("none".into(), 2)
        ]
    );
    let rows: Vec<&str> = none.rows.iter().map(|&i| a.hits[i].id.as_str()).collect();
    assert_eq!(rows.len(), 4);
}

#[test]
fn a_limit_keeps_the_first_rows_but_counts_every_match() {
    let q = Query {
        q: Some("kind:task".into()),
        sort: vec![serde_json::from_value(json!({"field": "priority"})).unwrap()],
        group: Some("statusType".into()),
        ..Query::default()
    };
    let a = arranged(&q, Some(2));
    assert_eq!(a.total, 6);
    assert_eq!(a.hits.len(), 2);
    let counted: usize = a.groups.iter().map(|g| g.count).sum();
    assert_eq!(counted, 6);
    assert!(a.groups.iter().flat_map(|g| &g.rows).all(|&i| i < 2));
}

#[test]
fn relative_dates_count_from_today() {
    let today = home::query::day_of("2026-01-31").unwrap();
    let day = |t: &str| home::query::relative_day(t, today).unwrap() - today;
    assert_eq!(day("today"), 0);
    assert_eq!(day("-7d"), -7);
    assert_eq!(day("2w"), 14);
    // A month on from 31 January is the last day of February.
    assert_eq!(day("+1m"), 28);
    assert_eq!(day("-1y"), -365);
    assert!(home::query::relative_day("soon", today).is_none());
}

#[test]
fn csv_quotes_what_needs_quoting() {
    let a = arranged(&words("kind:task"), None);
    let columns: Vec<String> = ["id", "title", "labels"].map(String::from).to_vec();
    let csv = home::query::csv::write(&a.hits, &columns);
    let mut lines = csv.lines();
    assert_eq!(lines.next(), Some("id,title,labels"));
    assert!(csv.contains("t-a,Fix login bug,bug; auth\r\n"));
    let oauth = arranged(&words("oauth"), None);
    let quoted = home::query::csv::write(&oauth.hits, &["body".into()]);
    assert_eq!(quoted, "body\r\n\"Mentions OAuth, twice.\"\r\n");
}

#[test]
fn csv_never_hands_a_spreadsheet_a_formula() {
    let mut log = seeded();
    let mut fields: Fields = defaults(&StatusModel::default());
    fields.insert("title".into(), json!("=HYPERLINK(\"http://x\")"));
    fields.insert("estimate".into(), json!(-3));
    let command = Command::Create {
        id: "t-z".into(),
        fields,
    };
    log.submit("c-z", ME, NOW, &command).unwrap();
    let model = StatusModel::default();
    let scope = Scope::new("p", log.state(), &model, ME, NOW);
    let filter = filter(json!({"field": "id", "op": "is", "value": "t-z"}))
        .compile()
        .unwrap();
    let hits = query::matching(&filter, &scope);
    let csv = home::query::csv::write(&hits, &["title".into(), "estimate".into()]);
    assert_eq!(
        csv,
        "title,estimate\r\n\"'=HYPERLINK(\"\"http://x\"\")\",-3\r\n"
    );
}
