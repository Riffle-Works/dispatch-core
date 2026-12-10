//! Linear's GraphQL API as a [`Tracker`]. One team per connection.
//!
//! Canonical values become Linear's: a state name becomes the team's state
//! id, label names become label ids (a label the team lacks is made first
//! when the connection says so, see [`Tracker::ensure_labels`]; otherwise
//! it is an error), the assignee is a user id, and `container` becomes the
//! issue's project and milestone.

pub mod csv;
pub mod export;
pub mod plan;
mod relations;
pub mod workspace;

use std::cell::RefCell;
use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::http::{Http, Request};
use crate::merge::Values;
use crate::tracker::{Comment, ErrorKind, Issue, Provider, Result, State, Tracker, TrackerError};

const API: &str = "https://api.linear.app/graphql";
const ISSUE_FIELDS: &str = "id identifier url updatedAt archivedAt title description priority state { name } assignee { id } labels { nodes { name } } project { id } projectMilestone { id } parent { id } relations(first: 25) { nodes { type relatedIssue { id } } pageInfo { hasNextPage } } inverseRelations(first: 25) { nodes { type issue { id } } pageInfo { hasNextPage } }";
/// Pages walked per pull, at 100 issues each.
const MAX_PAGES: usize = 50;

#[derive(Debug)]
pub struct Linear<H: Http> {
    pub(crate) http: H,
    key: String,
    team: String,
    /// Names to ids, read once per client.
    states: RefCell<Option<BTreeMap<String, String>>>,
    labels: RefCell<Option<BTreeMap<String, String>>>,
}

pub(crate) fn api(message: impl Into<String>) -> TrackerError {
    TrackerError::new(ErrorKind::Api, message)
}

/// An issue node as the sync sees it.
pub(crate) fn issue(node: &Value) -> Issue {
    let mut labels: Vec<String> = node["labels"]["nodes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l["name"].as_str())
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    labels.sort();
    let mut values = Values::new();
    values.insert("title".into(), node["title"].clone());
    let body = node["description"].as_str().unwrap_or("").trim_end();
    values.insert("body".into(), Value::from(body));
    values.insert("status".into(), node["state"]["name"].clone());
    values.insert(
        "priority".into(),
        Value::from(node["priority"].as_i64().unwrap_or(0)),
    );
    values.insert("labels".into(), Value::from(labels));
    values.insert("assignee".into(), node["assignee"]["id"].clone());
    values.insert(
        "container".into(),
        json!({ "project": node["project"]["id"], "milestone": node["projectMilestone"]["id"] }),
    );
    values.insert("parent".into(), node["parent"]["id"].clone());
    let (blocked_by, related_to) = relations::read(node);
    values.insert("blockedBy".into(), Value::from(blocked_by));
    values.insert("relatedTo".into(), Value::from(related_to));
    Issue {
        id: node["id"].as_str().unwrap_or("").to_owned(),
        key: node["identifier"].as_str().unwrap_or("").to_owned(),
        url: node["url"].as_str().unwrap_or("").to_owned(),
        updated_at: node["updatedAt"].as_str().unwrap_or("").to_owned(),
        values,
        archived: !node["archivedAt"].is_null(),
        truncated: relations::truncated(node),
    }
}

impl<H: Http> Linear<H> {
    /// A client for one team. `key` is the `Authorization` header: a
    /// personal API key as it is, an OAuth token as `Bearer <token>`.
    pub fn new(http: H, key: &str, team: &str) -> Self {
        Linear {
            http,
            key: key.to_owned(),
            team: team.to_owned(),
            states: RefCell::new(None),
            labels: RefCell::new(None),
        }
    }

    /// The team this client works in.
    pub fn team(&self) -> &str {
        &self.team
    }

    /// Run a query and return its `data`.
    pub(crate) fn query(&self, query: &str, variables: &Value) -> Result<Value> {
        let body = json!({ "query": query, "variables": variables }).to_string();
        let answer = self.http.send(&Request {
            method: "POST",
            url: API.into(),
            headers: vec![
                ("Authorization".into(), self.key.clone()),
                ("Content-Type".into(), "application/json".into()),
            ],
            body: Some(body),
        })?;
        let parsed: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
        let errors = parsed["errors"].as_array().cloned().unwrap_or_default();
        let limited = errors
            .iter()
            .any(|e| e["extensions"]["code"] == "RATELIMITED");
        if limited || answer.status == 429 {
            let reset = ["x-ratelimit-requests-reset", "x-ratelimit-complexity-reset"]
                .iter()
                .find_map(|h| answer.header(h).and_then(|v| v.parse::<i64>().ok()));
            return Err(TrackerError::new(
                ErrorKind::RateLimit {
                    retry_after_ms: reset,
                },
                "Linear rate limit",
            ));
        }
        if answer.status == 401 || answer.status == 403 {
            return Err(TrackerError::new(
                ErrorKind::Auth,
                "Linear refused the API key",
            ));
        }
        if let Some(e) = errors.first() {
            return Err(api(format!(
                "Linear: {}",
                e["message"].as_str().unwrap_or("an error")
            )));
        }
        if answer.status >= 400 {
            return Err(api(format!("Linear answered HTTP {}", answer.status)));
        }
        Ok(parsed["data"].clone())
    }

    /// The team's names to ids for states or labels, read once.
    pub(crate) fn names(&self, which: &str) -> Result<BTreeMap<String, String>> {
        let cache = if which == "states" {
            &self.states
        } else {
            &self.labels
        };
        if let Some(found) = cache.borrow().as_ref() {
            return Ok(found.clone());
        }
        let (field, kind) = if which == "states" {
            ("workflowStates", "WorkflowStateFilter")
        } else {
            ("issueLabels", "IssueLabelFilter")
        };
        let q = format!(
            "query($f: {kind}) {{ {field}(filter: $f, first: 250) {{ nodes {{ id name }} }} }}"
        );
        let data = self.query(
            &q,
            &json!({ "f": { "team": { "id": { "eq": self.team } } } }),
        )?;
        let map: BTreeMap<String, String> = data[field]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| {
                Some((
                    n["name"].as_str()?.to_lowercase(),
                    n["id"].as_str()?.to_owned(),
                ))
            })
            .collect();
        *cache.borrow_mut() = Some(map.clone());
        Ok(map)
    }

    /// Canonical values as Linear's issue input.
    fn input(&self, values: &Values) -> Result<Value> {
        let mut input = serde_json::Map::new();
        for (field, value) in values {
            match field.as_str() {
                "title" => {
                    input.insert("title".into(), value.clone());
                }
                "body" => {
                    input.insert("description".into(), value.clone());
                }
                "priority" => {
                    input.insert("priority".into(), value.clone());
                }
                "assignee" => {
                    input.insert("assigneeId".into(), value.clone());
                }
                "status" => {
                    let name = value.as_str().unwrap_or("").to_lowercase();
                    let id =
                        self.names("states")?.get(&name).cloned().ok_or_else(|| {
                            api(format!("Linear has no state `{name}` in this team"))
                        })?;
                    input.insert("stateId".into(), Value::from(id));
                }
                "labels" => {
                    let known = self.names("labels")?;
                    let ids: Vec<String> = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|n| {
                            known
                                .get(n)
                                .cloned()
                                .ok_or_else(|| api(format!("Linear has no label `{n}`")))
                        })
                        .collect::<Result<_>>()?;
                    input.insert("labelIds".into(), Value::from(ids));
                }
                "container" => {
                    input.insert("projectId".into(), value["project"].clone());
                    input.insert("projectMilestoneId".into(), value["milestone"].clone());
                }
                "parent" => {
                    input.insert("parentId".into(), value.clone());
                }
                _ => {}
            }
        }
        Ok(Value::Object(input))
    }
}

impl<H: Http> Tracker for Linear<H> {
    fn provider(&self) -> Provider {
        Provider::Linear
    }

    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>> {
        let q = format!(
            "query($f: IssueFilter, $after: String) {{ issues(filter: $f, after: $after, first: 100, includeArchived: true, orderBy: updatedAt) {{ nodes {{ {ISSUE_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let mut filter = json!({ "team": { "id": { "eq": self.team } } });
        if let Some(since) = since {
            filter["updatedAt"] = json!({ "gte": since });
        }
        let mut out = Vec::new();
        let mut after = Value::Null;
        for _ in 0..MAX_PAGES {
            let data = self.query(&q, &json!({ "f": filter, "after": after }))?;
            out.extend(
                data["issues"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(issue),
            );
            if data["issues"]["pageInfo"]["hasNextPage"] != true {
                return Ok(out);
            }
            after = data["issues"]["pageInfo"]["endCursor"].clone();
        }
        Err(api(
            "Linear returned more issues than one pass pages through; try again",
        ))
    }

    fn get(&self, ids: &[String]) -> Result<Vec<Issue>> {
        let q = format!(
            "query($f: IssueFilter) {{ issues(filter: $f, includeArchived: true) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"
        );
        let data = self.query(&q, &json!({ "f": { "id": { "in": ids } } }))?;
        Ok(data["issues"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(issue)
            .collect())
    }

    fn create(&self, values: &Values) -> Result<Issue> {
        let mut input = self.input(values)?;
        input["teamId"] = Value::from(self.team.as_str());
        let q = format!(
            "mutation($i: IssueCreateInput!) {{ issueCreate(input: $i) {{ success issue {{ {ISSUE_FIELDS} }} }} }}"
        );
        let data = self.query(&q, &json!({ "i": input }))?;
        let made = issue(&data["issueCreate"]["issue"]);
        if self.relate(&made.id, values)? {
            return self.fresh(&made.id);
        }
        Ok(made)
    }

    fn update(&self, id: &str, values: &Values) -> Result<Issue> {
        let input = self.input(values)?;
        let mut out = None;
        if input.as_object().is_some_and(|i| !i.is_empty()) {
            let q = format!(
                "mutation($id: String!, $i: IssueUpdateInput!) {{ issueUpdate(id: $id, input: $i) {{ success issue {{ {ISSUE_FIELDS} }} }} }}"
            );
            let data = self.query(&q, &json!({ "id": id, "i": input }))?;
            out = Some(issue(&data["issueUpdate"]["issue"]));
        }
        let related = self.relate(id, values)?;
        match out {
            Some(i) if !related => Ok(i),
            _ => self.fresh(id),
        }
    }

    fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        let data = self.query(
            "query($id: String!) { issue(id: $id) { comments(first: 250) { nodes { id body user { name } } } } }",
            &json!({ "id": id }),
        )?;
        Ok(data["issue"]["comments"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Comment {
                id: c["id"].as_str().unwrap_or("").to_owned(),
                body: c["body"].as_str().unwrap_or("").to_owned(),
                author: c["user"]["name"].as_str().unwrap_or("someone").to_owned(),
            })
            .collect())
    }

    fn add_comment(&self, id: &str, body: &str) -> Result<Comment> {
        let data = self.query(
            "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { comment { id body } } }",
            &json!({ "i": { "issueId": id, "body": body } }),
        )?;
        let c = &data["commentCreate"]["comment"];
        Ok(Comment {
            id: c["id"].as_str().unwrap_or("").to_owned(),
            body: body.to_owned(),
            author: "dispatch".into(),
        })
    }

    fn states(&self) -> Result<Vec<State>> {
        let data = self.query(
            "query($f: WorkflowStateFilter) { workflowStates(filter: $f, first: 250) { nodes { name type position } } }",
            &json!({ "f": { "team": { "id": { "eq": self.team } } } }),
        )?;
        let mut nodes: Vec<&Value> = data["workflowStates"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        nodes.sort_by(|a, b| {
            let p = |n: &Value| n["position"].as_f64().unwrap_or(0.0);
            p(a).total_cmp(&p(b))
        });
        Ok(nodes
            .into_iter()
            .filter_map(|n| {
                Some(State {
                    name: n["name"].as_str()?.to_owned(),
                    kind: n["type"].as_str()?.to_owned(),
                })
            })
            .collect())
    }

    /// Make the labels the team lacks, by name, and say which were made.
    fn ensure_labels(&self, names: &[String]) -> Result<Vec<String>> {
        let known = self.names("labels")?;
        let mut made = Vec::new();
        for name in names.iter().filter(|n| !known.contains_key(n.as_str())) {
            let data = self.query(
                "mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { issueLabel { id name } } }",
                &json!({ "i": { "name": name, "teamId": self.team } }),
            )?;
            let id = data["issueLabelCreate"]["issueLabel"]["id"]
                .as_str()
                .ok_or_else(|| api(format!("Linear made no label `{name}`")))?;
            self.labels
                .borrow_mut()
                .get_or_insert_with(BTreeMap::new)
                .insert(name.clone(), id.to_owned());
            made.push(name.clone());
        }
        Ok(made)
    }
}

#[cfg(test)]
mod tests;
