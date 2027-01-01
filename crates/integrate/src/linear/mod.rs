//! Linear's GraphQL API as a [`Tracker`]. One team per connection.
//!
//! Canonical values become Linear's: a state name becomes the team's state
//! id, label names become label ids (a label the team lacks is made first
//! when the connection says so, see [`Tracker::ensure_labels`]; otherwise
//! it is an error), the assignee is a user id, and `container` becomes the
//! issue's project and milestone.

pub mod csv;
pub mod export;
mod input;
pub mod plan;
mod relations;
pub mod workspace;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::http::{Http, Request};
use crate::merge::Values;
use crate::tracker::{
    Comment, ErrorKind, Issue, Provider, Remark, Result, State, Tracker, TrackerError,
};
use crate::watch::Watch;

const API: &str = "https://api.linear.app/graphql";
const ISSUE_FIELDS: &str = "id identifier url updatedAt archivedAt title description priority estimate dueDate cycle { number } state { name } assignee { id } labels { nodes { name } } project { id } projectMilestone { id } parent { id } relations(first: 25) { nodes { type relatedIssue { id } } pageInfo { hasNextPage } } inverseRelations(first: 25) { nodes { type issue { id } } pageInfo { hasNextPage } }";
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
    cycles: RefCell<Option<BTreeMap<u64, String>>>,
    /// Who follows this client's reads, if anyone: told each page, and
    /// asked before a request that hit a rate limit or the network is
    /// tried again. Without one such a request fails at once.
    watch: RefCell<Option<Arc<dyn Watch>>>,
}

pub(crate) fn api(message: impl Into<String>) -> TrackerError {
    TrackerError::new(ErrorKind::Api, message)
}

/// A workflow state's type as the board has them. Linear gives its
/// `Duplicate` state a type of its own; here it is one more canceled one,
/// since a board that refused it would refuse all the team's statuses.
pub(crate) fn state_type(kind: &str) -> &str {
    match kind {
        "duplicate" => "canceled",
        k => k,
    }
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
    values.insert("estimate".into(), crate::map::number(node.get("estimate")));
    values.insert("dueDate".into(), crate::map::day(node.get("dueDate")));
    values.insert("cycle".into(), node["cycle"]["number"].clone());
    values.insert(
        "archived".into(),
        Value::from(!node["archivedAt"].is_null()),
    );
    values.extend(relations::read(node));
    Issue {
        id: node["id"].as_str().unwrap_or("").to_owned(),
        key: node["identifier"].as_str().unwrap_or("").to_owned(),
        url: node["url"].as_str().unwrap_or("").to_owned(),
        updated_at: touched(node),
        values,
        archived: !node["archivedAt"].is_null(),
        truncated: relations::truncated(node),
    }
}

/// When an issue last changed. Linear leaves `updatedAt` alone when it
/// archives one, so the archive time counts too.
fn touched(node: &Value) -> String {
    let at = |f: &str| node[f].as_str().unwrap_or("").to_owned();
    at("updatedAt").max(at("archivedAt"))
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
            cycles: RefCell::new(None),
            watch: RefCell::new(None),
        }
    }

    /// Follow this client's reads with `watch` (see [`Watch`]).
    pub fn watch(&self, watch: Arc<dyn Watch>) {
        *self.watch.borrow_mut() = Some(watch);
    }

    /// Tell the watcher `count` more of `what` came in. `Err` when it
    /// says to stop.
    pub(crate) fn tell(&self, what: &str, count: usize) -> Result<()> {
        let watch = self.watch.borrow().clone();
        match watch {
            Some(w) if !w.read(what, count) => Err(crate::watch::stopped()),
            _ => Ok(()),
        }
    }

    /// The team this client works in.
    pub fn team(&self) -> &str {
        &self.team
    }

    /// Run a query and return its `data`. A rate limit or a network
    /// failure is tried again for as long as the watcher says to.
    pub(crate) fn query(&self, query: &str, variables: &Value) -> Result<Value> {
        let mut attempt = 0;
        loop {
            match self.query_once(query, variables) {
                Err(e) if crate::watch::passing(&e) => {
                    attempt += 1;
                    let watch = self.watch.borrow().clone();
                    if !watch.is_some_and(|w| w.failed(&e, attempt)) {
                        return Err(e);
                    }
                }
                answered => return answered,
            }
        }
    }

    fn query_once(&self, query: &str, variables: &Value) -> Result<Value> {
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
}

fn comment(c: &Value) -> Comment {
    Comment {
        id: c["id"].as_str().unwrap_or("").to_owned(),
        body: c["body"].as_str().unwrap_or("").to_owned(),
        author: c["user"]["name"].as_str().unwrap_or("someone").to_owned(),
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
            filter["or"] = json!([
                { "updatedAt": { "gte": since } },
                { "archivedAt": { "gte": since } },
            ]);
        }
        let mut out = Vec::new();
        let mut after = Value::Null;
        for _ in 0..MAX_PAGES {
            let data = self.query(&q, &json!({ "f": filter, "after": after }))?;
            let before = out.len();
            out.extend(
                data["issues"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(issue),
            );
            self.tell("issues", out.len() - before)?;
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
        let related = self.relate(&made.id, values)?;
        if self.archive(&made, values)? || related {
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
        let now = match out {
            Some(i) if !related => i,
            _ => self.fresh(id)?,
        };
        if self.archive(&now, values)? {
            return self.fresh(id);
        }
        Ok(now)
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
            .map(comment)
            .collect())
    }

    fn comments_since(&self, since: &str) -> Result<Option<Vec<Remark>>> {
        let filter = json!({
            "issue": { "team": { "id": { "eq": self.team } } },
            "createdAt": { "gte": since },
        });
        let mut out = Vec::new();
        let mut after = Value::Null;
        for _ in 0..MAX_PAGES {
            let data = self.query(
                "query($f: CommentFilter, $after: String) { comments(filter: $f, after: $after, first: 100) { nodes { id body createdAt user { name } issue { id } } pageInfo { hasNextPage endCursor } } }",
                &json!({ "f": filter, "after": after }),
            )?;
            let page = &data["comments"];
            out.extend(
                page["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| Remark {
                        issue: c["issue"]["id"].as_str().unwrap_or("").to_owned(),
                        created_at: c["createdAt"].as_str().unwrap_or("").to_owned(),
                        comment: comment(c),
                    }),
            );
            if page["pageInfo"]["hasNextPage"] != true {
                return Ok(Some(out));
            }
            after = page["pageInfo"]["endCursor"].clone();
        }
        Err(api(
            "Linear returned more comments than one pass pages through; try again",
        ))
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
            // `Duplicate` last, so a canceled task never maps to it by type.
            let p = |n: &Value| {
                let last = n["type"].as_str() == Some("duplicate");
                (last, n["position"].as_f64().unwrap_or(0.0))
            };
            let ((la, a), (lb, b)) = (p(a), p(b));
            la.cmp(&lb).then(a.total_cmp(&b))
        });
        Ok(nodes
            .into_iter()
            .filter_map(|n| {
                Some(State {
                    name: n["name"].as_str()?.to_owned(),
                    kind: state_type(n["type"].as_str()?).to_owned(),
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
#[cfg(test)]
mod tests_parity;
#[cfg(test)]
mod tests_watch;
