//! An issue's `blockedBy` and `relatedTo` as Linear relations.
//!
//! Linear keeps one relation per pair: `A blocks B` (B is blocked by A) or
//! `A related B`, listed under A's `relations` and B's `inverseRelations`.
//! So an issue's blockers are its inverse `blocks` relations, and its
//! related issues are its `related` ones on either side.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{Linear, api};
use crate::http::Http;
use crate::merge::Values;
use crate::tracker::{Issue, Result, Tracker};

/// One relation as it touches an issue: its id, which list it is in, and
/// the issue at the other end.
struct Edge {
    id: String,
    field: &'static str,
    other: String,
}

fn nodes<'a>(node: &'a Value, side: &str) -> impl Iterator<Item = &'a Value> {
    node[side]["nodes"].as_array().into_iter().flatten()
}

/// Every relation of an issue node that is a blocker or a related issue.
fn edges(node: &Value) -> Vec<Edge> {
    let mut out = Vec::new();
    for r in nodes(node, "relations") {
        match r["type"].as_str() {
            Some("related") => out.push(("related", r["relatedIssue"]["id"].as_str(), r)),
            Some("duplicate") => out.push(("duplicate", r["relatedIssue"]["id"].as_str(), r)),
            _ => {}
        }
    }
    for r in nodes(node, "inverseRelations") {
        match r["type"].as_str() {
            Some("blocks") => out.push(("blocks", r["issue"]["id"].as_str(), r)),
            Some("related") => out.push(("related", r["issue"]["id"].as_str(), r)),
            _ => {}
        }
    }
    out.into_iter()
        .filter_map(|(kind, other, r)| {
            Some(Edge {
                id: r["id"].as_str().unwrap_or("").to_owned(),
                field: match kind {
                    "blocks" => "blockedBy",
                    "duplicate" => "duplicateOf",
                    _ => "relatedTo",
                },
                other: other?.to_owned(),
            })
        })
        .collect()
}

/// An issue node's relations as values: `blockedBy` and `relatedTo`
/// (sorted ids) and `duplicateOf` (an id or null).
pub(super) fn read(node: &Value) -> Values {
    let (mut blocked, mut related, mut original) = (BTreeSet::new(), BTreeSet::new(), None);
    for e in edges(node) {
        match e.field {
            "blockedBy" => {
                blocked.insert(e.other);
            }
            "relatedTo" => {
                related.insert(e.other);
            }
            _ => original = Some(e.other),
        }
    }
    let mut out = Values::new();
    out.insert(
        "blockedBy".into(),
        Value::from(blocked.into_iter().collect::<Vec<_>>()),
    );
    out.insert(
        "relatedTo".into(),
        Value::from(related.into_iter().collect::<Vec<_>>()),
    );
    out.insert(
        "duplicateOf".into(),
        original.map_or(Value::Null, Value::from),
    );
    out
}

/// The relation lists a node holds only part of: those fields are not to
/// be trusted, or a push would drop what the read did not see.
pub(super) fn truncated(node: &Value) -> Vec<String> {
    let cut = ["relations", "inverseRelations"]
        .iter()
        .any(|side| node[*side]["pageInfo"]["hasNextPage"] == true);
    if cut {
        vec!["blockedBy".into(), "relatedTo".into(), "duplicateOf".into()]
    } else {
        Vec::new()
    }
}

/// A list's ids, or a single id as a list of one.
fn ids(v: &Value) -> BTreeSet<String> {
    if let Some(one) = v.as_str() {
        return BTreeSet::from([one.to_owned()]);
    }
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

impl<H: Http> Linear<H> {
    /// A fresh copy of one issue.
    pub(super) fn fresh(&self, id: &str) -> Result<Issue> {
        self.get(&[id.to_owned()])?
            .into_iter()
            .next()
            .ok_or_else(|| api(format!("Linear has no issue {id}")))
    }

    /// Make an issue's blockers and related issues the ones `values` lists
    /// (each list only when given), against its relations as they stand
    /// now. Says whether anything changed.
    pub(super) fn relate(&self, id: &str, values: &Values) -> Result<bool> {
        let wanted: Vec<(&str, BTreeSet<String>)> = ["blockedBy", "relatedTo", "duplicateOf"]
            .into_iter()
            .filter_map(|f| values.get(f).map(|v| (f, ids(v))))
            .collect();
        if wanted.is_empty() {
            return Ok(false);
        }
        let data = self.query(
            "query($id: String!) { issue(id: $id) { relations(first: 250) { nodes { id type relatedIssue { id } } pageInfo { hasNextPage } } inverseRelations(first: 250) { nodes { id type issue { id } } pageInfo { hasNextPage } } } }",
            &json!({ "id": id }),
        )?;
        if !truncated(&data["issue"]).is_empty() {
            return Err(api(format!(
                "issue {id} has more relations than one read holds; left them alone"
            )));
        }
        let have = edges(&data["issue"]);
        let mut changed = false;
        for (field, want) in &wanted {
            for e in have.iter().filter(|e| e.field == *field) {
                if !want.contains(&e.other) {
                    self.query(
                        "mutation($id: String!) { issueRelationDelete(id: $id) { success } }",
                        &json!({ "id": e.id }),
                    )?;
                    changed = true;
                }
            }
            for other in want {
                if have.iter().any(|e| e.field == *field && &e.other == other) {
                    continue;
                }
                let input = match *field {
                    "blockedBy" => {
                        json!({ "issueId": other, "relatedIssueId": id, "type": "blocks" })
                    }
                    "duplicateOf" => {
                        json!({ "issueId": id, "relatedIssueId": other, "type": "duplicate" })
                    }
                    _ => json!({ "issueId": id, "relatedIssueId": other, "type": "related" }),
                };
                self.query(
                    "mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }",
                    &json!({ "i": input }),
                )?;
                changed = true;
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::http::Canned;
    use crate::linear::Linear;
    use crate::merge::Values;
    use crate::tracker::Tracker;

    const NODE: &str = r#"{"id":"u-1","identifier":"DIS-9","url":"u","updatedAt":"2026-12-10T00:00:00.000Z","archivedAt":null,"title":"Spec","description":"","priority":0,"state":{"name":"Todo"},"assignee":null,"labels":{"nodes":[]},"project":{"id":"p-1"},"projectMilestone":{"id":"m-1"},"parent":{"id":"u-8"},"relations":{"nodes":[{"type":"related","relatedIssue":{"id":"u-3"}},{"type":"blocks","relatedIssue":{"id":"u-5"}}]},"inverseRelations":{"nodes":[{"type":"blocks","issue":{"id":"u-2"}},{"type":"related","issue":{"id":"u-4"}}]}}"#;

    fn body(client: &Linear<Canned>, n: usize) -> String {
        client.http.sent.borrow()[n].body.clone().unwrap()
    }

    #[test]
    fn an_issue_reads_its_parent_blockers_and_related_issues() {
        let page = format!(
            r#"{{"data":{{"issues":{{"nodes":[{NODE}],"pageInfo":{{"hasNextPage":false}}}}}}}}"#
        );
        let client = Linear::new(Canned::new([(200, page)]), "k", "team-1");
        let issue = client.changed_since(None).unwrap().remove(0);
        assert_eq!(issue.values["parent"], "u-8");
        assert_eq!(
            issue.values["blockedBy"],
            json!(["u-2"]),
            "u-1 blocks u-5: that is u-5's blocker, not u-1's"
        );
        assert_eq!(issue.values["relatedTo"], json!(["u-3", "u-4"]));
        assert_eq!(
            issue.values["container"],
            json!({ "project": "p-1", "milestone": "m-1" })
        );
    }

    #[test]
    fn an_update_sets_the_parent_and_makes_the_relations_match() {
        let updated = format!(r#"{{"data":{{"issueUpdate":{{"success":true,"issue":{NODE}}}}}}}"#);
        let have = r#"{"data":{"issue":{"relations":{"nodes":[{"id":"r-rel","type":"related","relatedIssue":{"id":"u-3"}}]},"inverseRelations":{"nodes":[{"id":"r-old","type":"blocks","issue":{"id":"u-2"}},{"id":"r-keep","type":"blocks","issue":{"id":"u-7"}}]}}}}"#;
        let ok = r#"{"data":{"x":{"success":true}}}"#;
        let fresh = format!(r#"{{"data":{{"issues":{{"nodes":[{NODE}]}}}}}}"#);
        let http = Canned::new([
            (200, updated),
            (200, have.to_owned()),
            (200, ok.to_owned()),
            (200, ok.to_owned()),
            (200, fresh),
        ]);
        let client = Linear::new(http, "k", "team-1");
        let values: Values = [
            ("parent".to_owned(), json!("u-8")),
            ("blockedBy".to_owned(), json!(["u-7", "u-9"])),
        ]
        .into();
        client.update("u-1", &values).unwrap();
        assert!(body(&client, 0).contains(r#""parentId":"u-8""#));
        assert!(
            !body(&client, 0).contains("blockedBy"),
            "relations are not issue input"
        );
        let delete = body(&client, 2);
        assert!(delete.contains("issueRelationDelete") && delete.contains(r#""id":"r-old""#));
        let create = body(&client, 3);
        assert!(create.contains("issueRelationCreate"), "{create}");
        assert!(
            create.contains(r#""issueId":"u-9""#)
                && create.contains(r#""relatedIssueId":"u-1""#)
                && create.contains(r#""type":"blocks""#),
            "u-9 blocks u-1: {create}"
        );
        assert_eq!(
            client.http.sent.borrow().len(),
            5,
            "the related list was not given, so it is left alone"
        );
    }

    #[test]
    fn a_cut_short_relation_list_is_never_trusted_or_pruned() {
        let cut = NODE.replace(
            r#""inverseRelations":{"nodes""#,
            r#""inverseRelations":{"pageInfo":{"hasNextPage":true},"nodes""#,
        );
        let page = format!(
            r#"{{"data":{{"issues":{{"nodes":[{cut}],"pageInfo":{{"hasNextPage":false}}}}}}}}"#
        );
        let client = Linear::new(Canned::new([(200, page)]), "k", "team-1");
        let issue = client.changed_since(None).unwrap().remove(0);
        assert_eq!(issue.truncated, ["blockedBy", "relatedTo", "duplicateOf"]);

        let have = r#"{"data":{"issue":{"relations":{"nodes":[],"pageInfo":{"hasNextPage":true}},"inverseRelations":{"nodes":[],"pageInfo":{"hasNextPage":false}}}}}"#;
        let client = Linear::new(Canned::new([(200, have)]), "k", "team-1");
        let values: Values = [("relatedTo".to_owned(), json!([]))].into();
        assert!(client.update("u-1", &values).is_err());
        assert_eq!(
            client.http.sent.borrow().len(),
            1,
            "nothing is deleted after a cut-short read"
        );
    }

    #[test]
    fn states_come_in_linears_order_with_their_types() {
        let states = r#"{"data":{"workflowStates":{"nodes":[{"name":"Duplicate","type":"duplicate","position":-1},{"name":"Done","type":"completed","position":3},{"name":"Backlog","type":"backlog","position":0},{"name":"In Progress","type":"started","position":2},{"name":"Todo","type":"unstarted","position":1}]}}}"#;
        let client = Linear::new(Canned::new([(200, states)]), "k", "team-1");
        let got: Vec<(String, String)> = client
            .states()
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.kind))
            .collect();
        assert_eq!(
            got,
            [
                ("Backlog", "backlog"),
                ("Todo", "unstarted"),
                ("In Progress", "started"),
                ("Done", "completed"),
                // Linear's own type for it, as the one the board has.
                ("Duplicate", "canceled"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }
}
