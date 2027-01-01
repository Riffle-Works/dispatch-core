//! The Linear client against canned answers.

use super::*;
use crate::http::Canned;

const NODE: &str = r#"{"id":"u-1","identifier":"ENG-1","url":"https://linear.app/x/ENG-1","updatedAt":"2026-07-05T00:00:00.000Z","archivedAt":null,"title":"T","description":"D\n","priority":2,"state":{"name":"In Progress"},"assignee":{"id":"user-9"},"labels":{"nodes":[{"name":"Web"}]}}"#;

#[test]
fn a_pull_reads_issues_into_canonical_values() {
    let page = format!(
        r#"{{"data":{{"issues":{{"nodes":[{NODE}],"pageInfo":{{"hasNextPage":false}}}}}}}}"#
    );
    let http = Canned::new([(200, page)]);
    let client = Linear::new(http, "lin_api_test", "team-1");
    let issues = client.changed_since(Some("2026-07-01T00:00:00Z")).unwrap();
    assert_eq!(issues[0].key, "ENG-1");
    assert_eq!(issues[0].values["status"], "In Progress");
    assert_eq!(issues[0].values["labels"], json!(["web"]));
    assert_eq!(issues[0].values["body"], "D");
    let sent = &client.http.sent.borrow()[0];
    assert_eq!(
        sent.headers[0],
        ("Authorization".into(), "lin_api_test".into()),
        "a personal key has no Bearer"
    );
    assert!(
        sent.body
            .as_ref()
            .unwrap()
            .contains("\"gte\":\"2026-07-01T00:00:00Z\"")
    );
}

#[test]
fn a_teams_new_comments_are_read_page_by_page_with_their_issues() {
    let page = |id: &str, more: bool| {
        (
            200,
            format!(
                r#"{{"data":{{"comments":{{"nodes":[{{"id":"{id}","body":"Hi","createdAt":"2026-07-06T00:00:00.000Z","user":{{"name":"Kim"}},"issue":{{"id":"u-1"}}}}],"pageInfo":{{"hasNextPage":{more},"endCursor":"c"}}}}}}}}"#
            ),
        )
    };
    let http = Canned::new([page("c-1", true), page("c-2", false)]);
    let client = Linear::new(http, "k", "team-1");
    let since = "2026-07-05T00:00:00.000Z";
    let all = client.comments_since(since).unwrap().unwrap();
    assert_eq!(
        all.iter().map(|r| &*r.comment.id).collect::<Vec<_>>(),
        ["c-1", "c-2"]
    );
    assert_eq!((&*all[0].issue, &*all[0].comment.author), ("u-1", "Kim"));
    let sent = client.http.sent.borrow();
    let body = sent[1].body.as_ref().unwrap();
    assert!(body.contains(since) && body.contains("team-1"), "{body}");
}

#[test]
fn an_update_sends_ids_for_names_and_a_rate_limit_is_its_own_error() {
    let states = r#"{"data":{"workflowStates":{"nodes":[{"id":"s-done","name":"Done"}]}}}"#;
    let updated = format!(r#"{{"data":{{"issueUpdate":{{"success":true,"issue":{NODE}}}}}}}"#);
    let http = Canned::new([(200, states.to_owned()), (200, updated)]);
    let client = Linear::new(http, "k", "team-1");
    let values: Values = [("status".to_owned(), json!("Done"))].into();
    client.update("u-1", &values).unwrap();
    assert!(
        client.http.sent.borrow()[1]
            .body
            .as_ref()
            .unwrap()
            .contains("\"stateId\":\"s-done\"")
    );
    let limited = Canned::new([(
        400,
        r#"{"errors":[{"message":"slow","extensions":{"code":"RATELIMITED"}}]}"#,
    )]);
    let err = Linear::new(limited, "k", "t")
        .get(&["u-1".into()])
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::RateLimit { .. }));
}

#[test]
fn only_the_labels_the_team_lacks_are_made() {
    let labels = r#"{"data":{"issueLabels":{"nodes":[{"id":"l-bug","name":"Bug"}]}}}"#;
    let made = r#"{"data":{"issueLabelCreate":{"issueLabel":{"id":"l-web","name":"web"}}}}"#;
    let client = Linear::new(Canned::new([(200, labels), (200, made)]), "k", "team-1");
    let names = vec!["bug".to_owned(), "web".to_owned()];
    assert_eq!(
        client.ensure_labels(&names).unwrap(),
        vec!["web".to_owned()]
    );
    let sent = client.http.sent.borrow();
    assert_eq!(sent.len(), 2);
    assert!(
        sent[1]
            .body
            .as_ref()
            .unwrap()
            .contains(r#""name":"web","teamId":"team-1""#)
    );
    drop(sent);
    assert!(
        client.ensure_labels(&names).unwrap().is_empty(),
        "known now: no call"
    );
}

#[test]
fn projects_and_milestones_are_read_in_pages_small_enough_for_linear() {
    use crate::workspace::{ContainerKind, Workspace};
    let first = r#"{"data":{"team":{"projects":{"nodes":[{"id":"p-1","name":"A","description":null,"updatedAt":"2026-07-01T00:00:00.000Z","archivedAt":null,"projectMilestones":{"nodes":[{"id":"m-1","name":"One","description":null,"updatedAt":"2026-07-01T00:00:00.000Z","archivedAt":null}],"pageInfo":{"hasNextPage":true,"endCursor":"m-c"}}}],"pageInfo":{"hasNextPage":true,"endCursor":"p-c"}}}}}"#;
    let extra = r#"{"data":{"project":{"projectMilestones":{"nodes":[{"id":"m-2","name":"Two","description":null,"updatedAt":"2026-07-01T00:00:00.000Z","archivedAt":null}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}"#;
    let second = r#"{"data":{"team":{"projects":{"nodes":[{"id":"p-2","name":"B","description":null,"updatedAt":"2026-07-01T00:00:00.000Z","archivedAt":null,"projectMilestones":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}"#;
    let client = Linear::new(
        Canned::new([(200, first), (200, extra), (200, second)]),
        "k",
        "team-1",
    );
    let all = client.containers().unwrap();
    let got: Vec<_> = all
        .iter()
        .map(|c| (c.kind, c.id.as_str(), c.project.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (ContainerKind::Project, "p-1", None),
            (ContainerKind::Milestone, "m-1", Some("p-1")),
            (ContainerKind::Milestone, "m-2", Some("p-1")),
            (ContainerKind::Project, "p-2", None),
        ]
    );
    let sent = client.http.sent.borrow();
    let bodies: Vec<&str> = sent.iter().map(|s| s.body.as_deref().unwrap()).collect();
    assert!(bodies[0].contains("first: 25") && !bodies[0].contains("first: 250"));
    assert!(bodies[1].contains(r#""after":"m-c""#) && bodies[1].contains(r#""id":"p-1""#));
    assert!(bodies[2].contains(r#""after":"p-c""#));
}

#[test]
fn projects_milestones_and_an_issues_place_are_read() {
    use crate::workspace::{ContainerKind, Workspace};
    let team = r#"{"data":{"team":{"projects":{"nodes":[{"id":"p-1","name":"Launch","description":"Why\n","updatedAt":"2026-07-01T00:00:00.000Z","archivedAt":null,"projectMilestones":{"nodes":[{"id":"m-1","name":"Beta","description":null,"updatedAt":"2026-07-02T00:00:00.000Z","archivedAt":null}]}}]}}}}"#;
    let client = Linear::new(Canned::new([(200, team)]), "k", "team-1");
    let all = client.containers().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        (all[0].kind, all[0].values["body"].as_str()),
        (ContainerKind::Project, Some("Why"))
    );
    assert_eq!(
        (all[1].kind, all[1].project.as_deref()),
        (ContainerKind::Milestone, Some("p-1"))
    );
    let placed = NODE.replace(
        r#""labels":{"nodes":[{"name":"Web"}]}"#,
        r#""labels":{"nodes":[]},"project":{"id":"p-1"},"projectMilestone":null"#,
    );
    assert_eq!(
        issue(&serde_json::from_str(&placed).unwrap()).values["container"],
        json!({ "project": "p-1", "milestone": null })
    );
    let input = client
        .input(
            &[(
                "container".to_owned(),
                json!({ "project": "p-1", "milestone": "m-1" }),
            )]
            .into(),
        )
        .unwrap();
    assert_eq!(
        (
            input["projectId"].as_str(),
            input["projectMilestoneId"].as_str()
        ),
        (Some("p-1"), Some("m-1"))
    );
}

#[test]
fn counts_read_each_team_and_the_plan_and_a_document_is_made_on_its_project() {
    use crate::workspace::{DocTarget, Workspace};
    let teams = r#"{"data":{"teams":{"nodes":[{"id":"t-1","name":"Eng","issueCount":120}]}}}"#;
    let closed = r#"{"data":{"issues":{"nodes":[{"state":{"type":"completed"}},{"state":{"type":"completed"}},{"state":{"type":"canceled"}}],"pageInfo":{"hasNextPage":false}}}}"#;
    let plan = r#"{"data":{"organization":{"subscription":null}}}"#;
    let doc = r#"{"data":{"documentCreate":{"document":{"id":"d-1","url":"https://linear.app/x/document/d-1"}}}}"#;
    let client = Linear::new(
        Canned::new([(200, teams), (200, closed), (200, plan), (200, doc)]),
        "k",
        "t-1",
    );
    let c = client.counts().unwrap();
    assert_eq!(
        (
            c.teams[0].active,
            c.teams[0].completed,
            c.teams[0].canceled,
            c.free
        ),
        (120, 2, 1, Some(true))
    );
    let d = client
        .create_document("Spec", "# Spec", &DocTarget::Project("p-1".into()))
        .unwrap();
    assert_eq!(d.id, "d-1");
    assert!(
        client.http.sent.borrow()[3]
            .body
            .as_ref()
            .unwrap()
            .contains(r#""projectId":"p-1""#)
    );
}

#[test]
fn a_key_that_is_not_an_issue_key_is_never_sent() {
    use crate::workspace::Workspace;
    let client = Linear::new(Canned::new([(200, "{}")]), "k", "t-1");
    assert!(client.by_key("ENG-1\") { x }").is_err());
    assert!(client.http.sent.borrow().is_empty());
    assert!(
        workspace::valid_key("ENG-12")
            && !workspace::valid_key("ENG-")
            && !workspace::valid_key("-1")
    );
}

#[test]
fn a_key_from_another_team_is_not_found() {
    use crate::workspace::Workspace;
    let with_team = |team: &str| {
        // NODE without its closing brace, then the team and the brace back.
        let node = NODE[..NODE.len() - 1].to_owned() + &format!(r#","team":{{"id":"{team}"}}}}"#);
        format!(r#"{{"data":{{"issue":{node}}}}}"#)
    };
    let ours = Linear::new(Canned::new([(200, with_team("team-1"))]), "k", "team-1");
    assert_eq!(ours.by_key("ENG-1").unwrap().unwrap().key, "ENG-1");
    let theirs = Linear::new(Canned::new([(200, with_team("team-2"))]), "k", "team-1");
    assert!(
        theirs.by_key("ENG-1").unwrap().is_none(),
        "another team's issue"
    );
}

/// A client for a canned team: its people, labels, states, a cycle, its
/// projects, three initiatives, two pages of issues, then `documents` when given (left out,
/// reading them fails).
fn canned_team(documents: Option<&str>) -> Linear<Canned> {
    let page = |field: &str, nodes: &str, next: bool| {
        let path_open = match field {
            "members" => r#"{"team":{"members":"#,
            "projects" => r#"{"team":{"projects":"#,
            _ => "",
        };
        let path_close = if path_open.is_empty() { "" } else { "}}" };
        let inner = format!(
            r#"{{"nodes":[{nodes}],"pageInfo":{{"hasNextPage":{next},"endCursor":"cur"}}}}"#
        );
        if path_open.is_empty() {
            format!(r#"{{"data":{{"{field}":{inner}}}}}"#)
        } else {
            format!(r#"{{"data":{path_open}{inner}{path_close}}}"#)
        }
    };
    let issue = |id: &str, n: u64| {
        format!(
            r#"{{"id":"{id}","identifier":"DIS-{n}","number":{n},"title":"T{n}","description":"D","priority":1,"state":{{"name":"Todo"}},"assignee":null,"project":{{"id":"p-1"}},"labels":{{"nodes":[{{"name":"Bug"}}]}},"relations":{{"nodes":[{{"type":"blocks","relatedIssue":{{"id":"i-2"}}}}],"pageInfo":{{"hasNextPage":false}}}},"attachments":{{"nodes":[]}},"comments":{{"nodes":[{{"id":"c-1","body":"hi","createdAt":"2026-11-01T00:00:00Z","user":{{"id":"u-1","name":"Ada"}},"parent":null,"reactionData":[{{"emoji":"👍","reactions":[{{}},{{}}]}}]}}],"pageInfo":{{"hasNextPage":true}}}},"archivedAt":null}}"#
        )
    };
    let mut answers = vec![
        (
            200,
            r#"{"data":{"team":{"id":"team-1","key":"DIS","name":"Dispatch"}}}"#.to_owned(),
        ),
        (
            200,
            page(
                "members",
                r#"{"id":"u-1","name":"Ada","email":"ada@example.com"}"#,
                false,
            ),
        ),
        (
            200,
            page(
                "issueLabels",
                r#"{"id":"l-1","name":"Bug","isGroup":false,"parent":null}"#,
                false,
            ),
        ),
        (
            200,
            page(
                "workflowStates",
                r#"{"name":"Done","type":"completed","position":2},{"name":"Todo","type":"unstarted","position":1}"#,
                false,
            ),
        ),
        (
            200,
            page(
                "cycles",
                r#"{"number":3,"startsAt":"2026-11-02T00:00:00Z","endsAt":"2026-11-16T00:00:00Z"}"#,
                false,
            ),
        ),
        // The team's projects: p-2 holds none of its issues yet.
        (200, page("projects", r#"{"id":"p-1"},{"id":"p-2"}"#, false)),
        (
            200,
            page(
                "initiatives",
                r#"{"id":"in-1","name":"Go","projects":{"nodes":[{"id":"p-1"},{"id":"p-9"}]}},{"id":"in-2","name":"Theirs","projects":{"nodes":[{"id":"p-9"}]}},{"id":"in-3","name":"Next","projects":{"nodes":[{"id":"p-2"}]}}"#,
                false,
            ),
        ),
        (200, page("issues", &issue("i-1", 1), true)),
        (200, page("issues", &issue("i-2", 2), false)),
    ];
    if let Some(nodes) = documents {
        answers.push((200, page("documents", nodes, false)));
    }
    Linear::new(Canned::new(answers), "k", "team-1")
}

#[test]
fn an_export_reads_the_whole_team_and_pages_its_issues() {
    let client = canned_team(Some(DOCUMENTS));
    let export = client.export().unwrap();
    assert_eq!(export.key, "DIS");
    assert_eq!(export.people[0].email, "ada@example.com");
    assert_eq!(export.states[0].name, "Todo", "states in Linear's order");
    assert_eq!(export.cycles[0].number, 3);
    let names: Vec<&str> = export.initiatives.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(
        names,
        ["Go", "Next"],
        "another team's initiative stays; one on a project of the team's with no issues yet comes"
    );
    assert_eq!(export.initiatives[0].projects, ["p-1"], "and its projects");
    assert_eq!(export.unread, Vec::<String>::new());
    assert_eq!(export.issues.len(), 2);
    let first = &export.issues[0];
    assert_eq!((first.number, first.priority), (1, 1));
    assert_eq!(first.relations[0].issue, "i-2");
    assert_eq!(first.comments[0].reactions, [("👍".to_owned(), 2)]);
    assert_eq!(export.truncated, ["DIS-1 comments", "DIS-2 comments"]);
    let sent = client.http.sent.borrow();
    let second_page = sent[8].body.as_ref().unwrap();
    assert!(second_page.contains(r#""after":"cur""#), "{second_page}");
    assert!(second_page.contains("includeArchived: true"));
    // GraphQL refuses a declared variable it does not use.
    let members = sent[1].body.as_ref().unwrap();
    assert!(
        members.contains("$team") && !members.contains("$f"),
        "{members}"
    );
}

/// Five documents: the team's, a page of it, one on a project of its
/// issues, another team's, and one on a cycle of the team.
const DOCUMENTS: &str = r#"{"id":"d-1","title":"Handbook","content":"H \n","sortOrder":2,"team":{"id":"team-1"}},{"id":"d-2","title":"Page","content":"p","sortOrder":9,"subDocumentSortOrder":1,"parentDocument":{"id":"d-1"}},{"id":"d-3","title":"Spec","content":"s","project":{"id":"p-1"}},{"id":"d-4","title":"Theirs","content":"t","team":{"id":"team-2"}},{"id":"d-5","title":"Sprint","content":"c","cycle":{"number":3,"team":{"id":"team-1"}}}"#;

#[test]
fn an_export_keeps_the_teams_documents_and_their_pages() {
    let export = canned_team(Some(DOCUMENTS)).export().unwrap();
    let docs: Vec<&str> = export.documents.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        docs,
        ["d-1", "d-2", "d-3", "d-5"],
        "another team's document stays"
    );
    let page = &export.documents[1];
    assert_eq!(
        (
            page.parent.as_deref(),
            page.sort_order,
            page.content.as_str()
        ),
        (Some("d-1"), 1.0, "p")
    );
    assert_eq!(export.documents[0].content, "H", "trailing space trimmed");
    assert_eq!(export.documents[3].cycle, Some(3));
}

#[test]
fn documents_linear_will_not_list_are_named_not_fatal() {
    let export = canned_team(None).export().unwrap();
    assert_eq!(export.documents, []);
    assert_eq!(export.issues.len(), 2, "the rest still came");
    let last = export.truncated.last().unwrap();
    assert!(last.starts_with("documents (not read: "), "{last}");
}
