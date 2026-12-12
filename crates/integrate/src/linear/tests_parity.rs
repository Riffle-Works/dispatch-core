//! The Linear client's parity fields against canned answers: estimate,
//! due date, cycle, archive and duplicate on issues; dates, status and
//! lead on projects.

use super::*;
use crate::http::Canned;
use crate::workspace::{ContainerKind, Workspace};

const NODE: &str = r#"{"id":"u-1","identifier":"DIS-9","url":"u","updatedAt":"2026-12-10T00:00:00.000Z","archivedAt":null,"title":"T","description":"","priority":0,"estimate":3,"dueDate":"2026-12-20","cycle":{"number":4},"state":{"name":"Todo"},"assignee":null,"labels":{"nodes":[]},"relations":{"nodes":[{"type":"duplicate","relatedIssue":{"id":"u-7"}}]},"inverseRelations":{"nodes":[]}}"#;

fn body(client: &Linear<Canned>, n: usize) -> String {
    client.http.sent.borrow()[n].body.clone().unwrap()
}

#[test]
fn an_issue_reads_its_estimate_due_date_cycle_and_duplicate() {
    let page = format!(
        r#"{{"data":{{"issues":{{"nodes":[{NODE}],"pageInfo":{{"hasNextPage":false}}}}}}}}"#
    );
    let client = Linear::new(Canned::new([(200, page)]), "k", "team-1");
    let issue = client.changed_since(None).unwrap().remove(0);
    assert_eq!(issue.values["estimate"], json!(3));
    assert_eq!(issue.values["dueDate"], "2026-12-20");
    assert_eq!(issue.values["cycle"], json!(4));
    assert_eq!(issue.values["archived"], json!(false));
    assert_eq!(issue.values["duplicateOf"], "u-7");
}

#[test]
fn an_update_sends_the_estimate_due_date_and_the_cycles_id() {
    let cycles =
        r#"{"data":{"cycles":{"nodes":[{"id":"cy-3","number":3},{"id":"cy-4","number":4}]}}}"#;
    let updated = format!(r#"{{"data":{{"issueUpdate":{{"success":true,"issue":{NODE}}}}}}}"#);
    let http = Canned::new([(200, cycles.to_owned()), (200, updated)]);
    let client = Linear::new(http, "k", "team-1");
    let values: Values = [
        ("estimate".to_owned(), json!(5)),
        ("dueDate".to_owned(), json!("2027-01-04")),
        ("cycle".to_owned(), json!(4)),
    ]
    .into();
    client.update("u-1", &values).unwrap();
    let sent = body(&client, 1);
    assert!(sent.contains(r#""estimate":5"#), "{sent}");
    assert!(sent.contains(r#""dueDate":"2027-01-04""#), "{sent}");
    assert!(sent.contains(r#""cycleId":"cy-4""#), "{sent}");
}

#[test]
fn archiving_an_issue_is_its_own_mutation() {
    let fresh = format!(r#"{{"data":{{"issues":{{"nodes":[{NODE}]}}}}}}"#);
    let archived = fresh.replace(
        r#""archivedAt":null"#,
        r#""archivedAt":"2026-12-10T00:00:00.000Z""#,
    );
    let ok = r#"{"data":{"issueArchive":{"success":true}}}"#;
    let http = Canned::new([(200, fresh), (200, ok.to_owned()), (200, archived)]);
    let client = Linear::new(http, "k", "team-1");
    let values: Values = [("archived".to_owned(), json!(true))].into();
    let issue = client.update("u-1", &values).unwrap();
    assert!(body(&client, 1).contains("issueArchive"));
    assert_eq!(issue.values["archived"], json!(true));
}

#[test]
fn a_project_update_sends_dates_lead_and_the_status_of_that_type() {
    let statuses = r#"{"data":{"projectStatuses":{"nodes":[{"id":"st-late","type":"started","position":2},{"id":"st-go","type":"started","position":1},{"id":"st-plan","type":"planned","position":0}]}}}"#;
    let project = r#"{"data":{"projectUpdate":{"project":{"id":"p-1","name":"Launch","description":"","updatedAt":"2026-12-10T00:00:00.000Z","archivedAt":null,"startDate":"2026-12-01","targetDate":"2027-02-01","lead":{"id":"user-9"},"status":{"type":"started"}}}}}"#;
    let http = Canned::new([(200, statuses.to_owned()), (200, project.to_owned())]);
    let client = Linear::new(http, "k", "team-1");
    let values: Values = [
        ("startDate".to_owned(), json!("2026-12-01")),
        ("dueDate".to_owned(), json!("2027-02-01")),
        ("lead".to_owned(), json!("user-9")),
        ("state".to_owned(), json!("started")),
    ]
    .into();
    let c = client
        .update_container(ContainerKind::Project, "p-1", &values)
        .unwrap();
    let sent = body(&client, 1);
    assert!(sent.contains(r#""statusId":"st-go""#), "{sent}");
    assert!(sent.contains(r#""leadId":"user-9""#), "{sent}");
    assert!(sent.contains(r#""targetDate":"2027-02-01""#), "{sent}");
    assert!(sent.contains(r#""startDate":"2026-12-01""#), "{sent}");
    assert_eq!(c.values["state"], "started");
    assert_eq!(c.values["lead"], "user-9");
    assert_eq!(c.values["dueDate"], "2027-02-01");
}

#[test]
fn an_archive_counts_as_a_change_and_is_asked_for() {
    let late = NODE.replace(
        r#""archivedAt":null"#,
        r#""archivedAt":"2026-12-11T00:00:00.000Z""#,
    );
    let page = format!(
        r#"{{"data":{{"issues":{{"nodes":[{late}],"pageInfo":{{"hasNextPage":false}}}}}}}}"#
    );
    let client = Linear::new(Canned::new([(200, page)]), "k", "team-1");
    let issue = client
        .changed_since(Some("2026-12-10T12:00:00Z"))
        .unwrap()
        .remove(0);
    assert_eq!(issue.updated_at, "2026-12-11T00:00:00.000Z");
    let sent = body(&client, 0);
    assert!(
        sent.contains(r#""archivedAt":{"gte":"2026-12-10T12:00:00Z"}"#),
        "{sent}"
    );
}
