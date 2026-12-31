//! Reading trackers' CSV exports, and planning them as an import.

use serde_json::json;

use super::{read, rows};
use crate::linear::plan::{Have, HavePerson, Step, plan};

#[test]
fn cells_hold_commas_quotes_and_line_breaks() {
    let text = "a,b,c\r\n\"x, y\",\"say \"\"hi\"\"\",\"two\nlines\"\n\n1,,3";
    assert_eq!(
        rows(text).unwrap(),
        [
            vec!["a", "b", "c"],
            vec!["x, y", "say \"hi\"", "two\nlines"],
            vec!["1", "", "3"],
        ]
    );
    assert!(rows("a,\"b").is_err(), "an open quote is refused");
}

#[test]
fn a_linear_csv_keeps_keys_people_labels_and_parents() {
    let text = "\u{feff}ID,Team,Title,Description,Status,Estimate,Priority,Assignee,Creator,Labels,Due Date,Parent issue,Created\n\
        ENG-12,Eng,Login fails,Steps,In Progress,3,High,ada@example.com,Wyat Example,\"Bug, Frontend\",2026-12-20,,2026-11-01T10:00:00.000Z\n\
        ENG-40,Eng,Write the fix,,Todo,,No priority,,,Bug,,ENG-12,2026-11-04\n\
        ENG-41,Eng,Old idea,,Canceled,,Low,,,,,,2026-10-04\n";
    let e = read(text).unwrap();
    assert_eq!((e.key.as_str(), e.source.as_deref()), ("ENG", Some("csv")));
    let login = &e.issues[0];
    assert_eq!((login.number, login.identifier.as_str()), (12, "ENG-12"));
    assert_eq!(login.labels, ["Bug", "Frontend"]);
    assert_eq!((login.priority, login.estimate), (2, Some(3.0)));
    assert_eq!(login.due_date.as_deref(), Some("2026-12-20"));
    assert_eq!(login.assignee.as_deref(), Some("ada@example.com"));
    assert_eq!(e.issues[1].parent.as_deref(), Some("ENG-12"));
    let states: Vec<(&str, &str)> = e
        .states
        .iter()
        .map(|s| (s.name.as_str(), s.kind.as_str()))
        .collect();
    assert_eq!(
        states,
        [
            ("Todo", "unstarted"),
            ("In Progress", "started"),
            ("Canceled", "canceled")
        ]
    );
    assert_eq!(e.labels.len(), 2, "labels once, by name");
    assert_eq!(e.people.len(), 2);
}

#[test]
fn a_jira_csv_reads_repeated_label_columns() {
    let text = "Summary,Issue key,Issue id,Status,Priority,Reporter,Labels,Labels\n\
        Crash on start,PROJ-5,10001,Done,Highest,lin@example.com,api,urgent\n";
    let e = read(text).unwrap();
    let i = &e.issues[0];
    assert_eq!((i.id.as_str(), i.number, i.priority), ("PROJ-5", 5, 1));
    assert_eq!(i.labels, ["api", "urgent"]);
    assert_eq!(e.states[0].kind, "completed");
}

#[test]
fn a_jira_csv_finds_parents_by_jiras_own_number_and_says_which_are_missing() {
    // Jira's `Parent` holds the parent's `Issue id`, not its key.
    let text = "Summary,Issue key,Issue id,Parent\n\
        Find the cause,PROJ-6,10002,10001\n\
        Crash on start,PROJ-5,10001,\n\
        Write it up,PROJ-7,10003,PROJ-5\n\
        Left behind,PROJ-8,10004,9000\n";
    let e = read(text).unwrap();
    let parents: Vec<Option<&str>> = e.issues.iter().map(|i| i.parent.as_deref()).collect();
    assert_eq!(parents, [Some("PROJ-5"), None, Some("PROJ-5"), None]);
    assert_eq!(
        e.truncated,
        ["row 5: parent `9000` left out: it is not in the file"]
    );
}

#[test]
fn a_jira_csv_keeps_its_due_dates_and_says_which_it_cannot_read() {
    let text = "Summary,Issue key,Due date\n\
        Crash on start,PROJ-5,30/Dec/26 12:00 AM\n\
        Slow search,PROJ-6,10/12/2026\n\
        Old idea,PROJ-7,\n";
    let e = read(text).unwrap();
    assert_eq!(e.issues[0].due_date.as_deref(), Some("2026-12-30"));
    assert_eq!(e.issues.len(), 3, "a row comes over without its date");
    assert_eq!(e.issues[1].due_date, None);
    assert_eq!(
        e.truncated,
        ["row 3: due date `10/12/2026` left out: write it as 2026-12-30"]
    );
}

#[test]
fn a_file_without_keys_ids_rows_by_their_cells() {
    let text = "Title,Status\nOne,Todo\nTwo,Todo\n,Todo\n";
    let a = read(text).unwrap();
    let b = read("Title,Status\nTwo,Todo\nOne,Todo\n").unwrap();
    assert_eq!(a.issues[0].id, b.issues[1].id, "the same row, the same id");
    assert_ne!(a.issues[0].id, a.issues[1].id);
    assert_eq!(a.truncated, ["row 4: no title"]);
    assert!(read("Status\nTodo\n").is_err(), "a title column is needed");
}

#[test]
fn a_csv_import_never_poses_as_linear() {
    let text = "ID,Title,Assignee,Labels\nENG-12,Login fails,Ada Lovelace,Bug\n";
    let p = plan(
        &read(text).unwrap(),
        &Have {
            key: "ENG".into(),
            ..Have::default()
        },
    );
    let made = p.steps.iter().find_map(|s| match s {
        Step::Create { id, params } => Some((id, params)),
        _ => None,
    });
    let (id, params) = made.unwrap();
    assert_eq!(id, "csv-eng-12");
    assert_eq!(params["fields"]["external"], "csv:ENG-12");
    assert_eq!(params["fields"]["number"], 12);
    assert!(
        params["fields"]["movedFrom"].is_null(),
        "the key is its own"
    );
    assert!(p.people.is_empty(), "no Linear ids to map");
    assert!(p.steps.contains(&Step::Person {
        handle: "ada-lovelace".into(),
        exists: false,
        params: json!({ "handle": "ada-lovelace", "name": "Ada Lovelace" }),
    }));
    assert_eq!(params["assignee"], "ada-lovelace");
}

#[test]
fn a_person_known_by_handle_alone_is_not_made_twice() {
    let know = |handle: &str, name: Option<&str>| HavePerson {
        handle: handle.into(),
        name: name.map(str::to_owned),
        ..HavePerson::default()
    };
    let have = Have {
        key: "ENG".into(),
        people: vec![
            know("ada", Some("Ada Lovelace")),
            know("grace-hopper", None),
            know("alan-t", Some("Alan Turner")),
        ],
        ..Have::default()
    };
    let to = |who: &str| {
        let p = plan(&read(&format!("Title,Assignee\nx,{who}\n")).unwrap(), &have);
        let made = p
            .steps
            .iter()
            .any(|s| matches!(s, Step::Person { exists: false, .. }));
        let task = p.steps.iter().find_map(|s| match s {
            Step::Create { params, .. } => params["assignee"].as_str().map(str::to_owned),
            _ => None,
        });
        (task.unwrap(), made)
    };
    for who in ["ada", "Ada", "ada lovelace"] {
        assert_eq!(to(who), ("ada".into(), false), "{who}");
    }
    assert_eq!(to("Grace Hopper"), ("grace-hopper".into(), false));
    // Someone else: another name than the one known, or an email of their own.
    assert_eq!(to("Alan T"), ("alan-t-2".into(), true));
    assert_eq!(to("ada@example.com"), ("ada-2".into(), true));
}
