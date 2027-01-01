//! An in-memory tracker and board for tests: no network, no core.

mod workspace;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::engine::{Incoming, Local, LocalComment, LocalTask, iso};
use crate::merge::{Values, millis};
use crate::tracker::{
    Comment, ErrorKind, Issue, Provider, Remark, Result, State, Tracker, TrackerError,
};
use crate::workspace::{Container, DocTarget, Document, Viewer};

pub use workspace::FakeAs;

/// A tracker whose issues live in memory, with its own clock: every write
/// moves `now` on by a second.
#[derive(Debug)]
pub struct FakeTracker {
    pub provider: Provider,
    pub issues: RefCell<BTreeMap<String, Issue>>,
    pub comments: RefCell<BTreeMap<String, Vec<Comment>>>,
    pub now: RefCell<i64>,
    /// Every call, by name.
    pub calls: RefCell<Vec<String>>,
    /// The next call fails with this.
    pub fail_next: RefCell<Option<TrackerError>>,
    /// Who the current call acts as: `app` (the connection's token), or a
    /// person (see [`FakeTracker::as_person`]).
    pub acting: RefCell<String>,
    /// Every field written, as (issue, field, who wrote it).
    pub edits: RefCell<Vec<(String, String, String)>>,
    /// The team's labels.
    pub labels: RefCell<BTreeSet<String>>,
    /// Projects and milestones, by id.
    pub containers: RefCell<BTreeMap<String, Container>>,
    /// Documents made: the document, its title, content and target.
    pub documents: RefCell<Vec<(Document, String, String, DocTarget)>>,
    /// Who the token belongs to.
    pub initiatives: RefCell<Vec<crate::linear::export::Initiative>>,
    pub viewer: RefCell<Viewer>,
    /// The plan: `Some(true)` is Free.
    pub free: RefCell<Option<bool>>,
    /// Tokens the service refuses: every call acting as one of these
    /// fails as unauthorized.
    pub refuse: RefCell<BTreeSet<String>>,
    /// The team's workflow states with their types.
    pub states: RefCell<Vec<State>>,
}

impl FakeTracker {
    pub fn new(provider: Provider, now: i64) -> Self {
        FakeTracker {
            provider,
            issues: RefCell::new(BTreeMap::new()),
            comments: RefCell::new(BTreeMap::new()),
            now: RefCell::new(now),
            calls: RefCell::new(Vec::new()),
            fail_next: RefCell::new(None),
            acting: RefCell::new("app".into()),
            edits: RefCell::new(Vec::new()),
            labels: RefCell::new(BTreeSet::new()),
            containers: RefCell::new(BTreeMap::new()),
            initiatives: RefCell::new(Vec::new()),
            documents: RefCell::new(Vec::new()),
            viewer: RefCell::new(Viewer {
                id: "u-app".into(),
                name: "Dispatch".into(),
                organization_id: "org-1".into(),
                organization_name: "Acme".into(),
            }),
            free: RefCell::new(Some(true)),
            refuse: RefCell::new(BTreeSet::new()),
            states: RefCell::new(Vec::new()),
        }
    }

    /// Who wrote `field` of an issue last, as recorded.
    pub fn editor(&self, id: &str, field: &str) -> Option<String> {
        self.edits
            .borrow()
            .iter()
            .rev()
            .find(|(i, f, _)| i == id && f == field)
            .map(|(_, _, w)| w.clone())
    }

    fn record(&self, id: &str, values: &Values) {
        let who = self.acting.borrow().clone();
        let mut edits = self.edits.borrow_mut();
        for field in values.keys() {
            edits.push((id.to_owned(), field.clone(), who.clone()));
        }
    }

    pub(crate) fn tick(&self) -> String {
        *self.now.borrow_mut() += 1000;
        iso(*self.now.borrow())
    }

    pub(crate) fn call(&self, name: &str) -> Result<()> {
        self.calls.borrow_mut().push(name.to_owned());
        if self.refuse.borrow().contains(self.acting.borrow().as_str()) {
            return Err(TrackerError::new(ErrorKind::Auth, "token refused"));
        }
        self.fail_next.borrow_mut().take().map_or(Ok(()), Err)
    }

    /// A person edits an issue on the service.
    pub fn edit(&self, id: &str, field: &str, value: Value) {
        let at = self.tick();
        let mut issues = self.issues.borrow_mut();
        let issue = issues.get_mut(id).expect("an issue");
        if field == "archived" {
            issue.archived = value.as_bool() == Some(true);
        }
        issue.values.insert(field.to_owned(), value);
        issue.updated_at = at;
    }

    /// A person opens an issue on the service.
    pub fn open(&self, values: Values) -> String {
        let n = self.issues.borrow().len() + 1;
        // The shape each service's ids have: a number, or a UUID.
        let id = match self.provider {
            Provider::Github => n.to_string(),
            Provider::Linear => format!("{n:08x}-0000-4000-8000-000000000000"),
        };
        let at = self.tick();
        self.issues.borrow_mut().insert(
            id.clone(),
            Issue {
                id: id.clone(),
                key: match self.provider {
                    Provider::Github => format!("#{n}"),
                    Provider::Linear => format!("ENG-{n}"),
                },
                url: format!("https://example.invalid/{n}"),
                updated_at: at,
                values,
                archived: false,
                truncated: Vec::new(),
            },
        );
        id
    }

    pub fn value(&self, id: &str, field: &str) -> Value {
        self.issues.borrow()[id]
            .values
            .get(field)
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Someone comments on the service.
    pub fn add_comment_as(&self, id: &str, body: &str, author: &str) {
        let mut all = self.comments.borrow_mut();
        let list = all.entry(id.to_owned()).or_default();
        list.push(Comment {
            id: format!("c-{id}-{}", list.len() + 1),
            body: body.to_owned(),
            author: author.to_owned(),
        });
    }

    pub fn rate_limit_next(&self) {
        *self.fail_next.borrow_mut() = Some(TrackerError::new(
            ErrorKind::RateLimit {
                retry_after_ms: None,
            },
            "rate limited",
        ));
    }
}

impl Tracker for FakeTracker {
    fn provider(&self) -> Provider {
        self.provider
    }

    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>> {
        self.call("changed_since")?;
        let since = since.and_then(millis).unwrap_or(i64::MIN);
        Ok(self
            .issues
            .borrow()
            .values()
            .filter(|i| millis(&i.updated_at).unwrap_or(0) >= since)
            .cloned()
            .collect())
    }

    fn get(&self, ids: &[String]) -> Result<Vec<Issue>> {
        self.call("get")?;
        let issues = self.issues.borrow();
        Ok(ids
            .iter()
            .filter_map(|id| issues.get(id).cloned())
            .collect())
    }

    fn create(&self, values: &Values) -> Result<Issue> {
        self.call("create")?;
        let id = self.open(values.clone());
        self.record(&id, values);
        Ok(self.issues.borrow()[&id].clone())
    }

    fn update(&self, id: &str, values: &Values) -> Result<Issue> {
        self.call("update")?;
        let at = self.tick();
        let mut issues = self.issues.borrow_mut();
        let issue = issues
            .get_mut(id)
            .ok_or_else(|| TrackerError::new(ErrorKind::Api, "no such issue"))?;
        if let Some(a) = values.get("archived").and_then(Value::as_bool) {
            issue.archived = a;
        }
        issue.values.extend(values.clone());
        issue.updated_at = at;
        let issue = issue.clone();
        drop(issues);
        self.record(id, values);
        Ok(issue)
    }

    fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        self.call("comments")?;
        Ok(self.comments.borrow().get(id).cloned().unwrap_or_default())
    }

    /// Linear's read of a whole team, as GitHub has none. The fake keeps no
    /// comment times, so it gives every one; the sync knows those it saw.
    fn comments_since(&self, since: &str) -> Result<Option<Vec<Remark>>> {
        if self.provider != Provider::Linear {
            return Ok(None);
        }
        self.call("comments_since")?;
        let all = self.comments.borrow();
        let remarks = all.iter().flat_map(|(issue, list)| {
            list.iter().map(|comment| Remark {
                issue: issue.clone(),
                created_at: since.to_owned(),
                comment: comment.clone(),
            })
        });
        Ok(Some(remarks.collect()))
    }

    fn add_comment(&self, id: &str, body: &str) -> Result<Comment> {
        self.call("add_comment")?;
        let mut all = self.comments.borrow_mut();
        let list = all.entry(id.to_owned()).or_default();
        let c = Comment {
            id: format!("c-{id}-{}", list.len() + 1),
            body: body.to_owned(),
            author: match self.acting.borrow().as_str() {
                "app" => "sync-bot".into(),
                who => who.to_owned(),
            },
        };
        list.push(c.clone());
        Ok(c)
    }

    fn states(&self) -> Result<Vec<State>> {
        Ok(self.states.borrow().clone())
    }

    fn ensure_labels(&self, names: &[String]) -> Result<Vec<String>> {
        self.call("ensure_labels")?;
        let mut labels = self.labels.borrow_mut();
        Ok(names
            .iter()
            .filter(|n| labels.insert((*n).clone()))
            .cloned()
            .collect())
    }
}

/// A board in memory. Writes stamp `updated` from its own clock.
#[derive(Debug, Default)]
pub struct FakeBoard {
    pub tasks: BTreeMap<String, LocalTask>,
    pub notes: Vec<(String, String)>,
    pub now: i64,
    /// Links other projects on the same core hold: external to project id.
    pub elsewhere: BTreeMap<String, String>,
}

impl FakeBoard {
    pub fn new(now: i64) -> Self {
        FakeBoard {
            now,
            ..FakeBoard::default()
        }
    }

    fn tick(&mut self) -> String {
        self.now += 1000;
        iso(self.now)
    }

    /// A person edits a task.
    pub fn edit(&mut self, id: &str, field: &str, value: Value) {
        let at = self.tick();
        let task = self.tasks.get_mut(id).expect("a task");
        task.fields.insert(field.to_owned(), value);
        task.updated = at;
    }

    /// `actor` edits a task.
    pub fn edit_as(&mut self, id: &str, field: &str, value: Value, actor: &str) {
        self.edit(id, field, value);
        let task = self.tasks.get_mut(id).expect("a task");
        task.authors.insert(field.to_owned(), actor.to_owned());
    }

    pub fn add(&mut self, id: &str, fields: Values) {
        let at = self.tick();
        let mut fields = fields;
        fields
            .entry("created".into())
            .or_insert_with(|| Value::from(at.clone()));
        self.tasks.insert(
            id.to_owned(),
            LocalTask {
                id: id.to_owned(),
                fields,
                updated: at,
                comments: Vec::new(),
                authors: BTreeMap::new(),
            },
        );
    }

    pub fn value(&self, id: &str, field: &str) -> Value {
        self.tasks[id]
            .fields
            .get(field)
            .cloned()
            .unwrap_or(Value::Null)
    }
}

impl Local for FakeBoard {
    fn linked_elsewhere(&mut self, external: &str) -> Option<String> {
        self.elsewhere.get(external).cloned()
    }

    fn tasks(&mut self) -> std::result::Result<Vec<LocalTask>, String> {
        Ok(self.tasks.values().cloned().collect())
    }

    fn create(&mut self, fields: Values) -> std::result::Result<String, String> {
        let id = format!("t-{}", self.tasks.len() + 1);
        self.add(&id, fields);
        Ok(id)
    }

    fn set(&mut self, id: &str, fields: Values) -> std::result::Result<(), String> {
        let at = self.tick();
        let task = self.tasks.get_mut(id).ok_or("no task")?;
        for field in fields.keys() {
            task.authors
                .insert(field.clone(), "agent:dispatch-sync".into());
        }
        task.fields.extend(fields);
        task.updated = at;
        Ok(())
    }

    fn comment(&mut self, id: &str, comment: &Incoming) -> std::result::Result<(), String> {
        let task = self.tasks.get_mut(id).ok_or("no task")?;
        let key = format!("{id}/{}", task.comments.len() + 1);
        task.comments.push(LocalComment {
            key,
            text: comment.body.clone(),
            author: Some(comment.author.clone()),
            external: Some(comment.external.clone()),
        });
        Ok(())
    }

    fn note(&mut self, id: &str, text: &str) -> std::result::Result<(), String> {
        self.notes.push((id.to_owned(), text.to_owned()));
        Ok(())
    }
}

/// One pull request on a [`FakeGithub`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePull {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub head_sha: String,
    /// `open` or `closed`.
    pub state: String,
    pub merged: bool,
    pub merge_sha: Option<String>,
}

/// What a [`FakeGithub`] holds and what it was asked.
#[derive(Debug, Clone, Default)]
pub struct GithubState {
    pub pulls: Vec<FakePull>,
    /// Reviews, line comments and conversation comments by pull request,
    /// as GitHub's JSON.
    pub reviews: BTreeMap<u64, Vec<Value>>,
    pub line_comments: BTreeMap<u64, Vec<Value>>,
    pub comments: BTreeMap<u64, Vec<Value>>,
    /// CI by commit, as GitHub's JSON: commit statuses and check runs.
    pub statuses: BTreeMap<String, Vec<Value>>,
    pub check_runs: BTreeMap<String, Vec<Value>>,
    /// Merge methods the repository allows; all of them when empty.
    pub disallow: Vec<String>,
    /// The next merge is refused with this (branch protection, say).
    pub refuse_merge: Option<String>,
    /// Every request: method, path after the repository, and body.
    pub requests: Vec<(String, String, Option<Value>)>,
    pub next_id: u64,
}

/// GitHub's pull-request API for one repository, in memory: what landing a
/// run uses. Answers requests from [`Github`](crate::github::Github), in
/// process or behind a test's HTTP server, and lets a test act as people
/// on GitHub (merge, close, review, comment).
#[derive(Debug, Default)]
pub struct FakeGithub {
    pub state: std::sync::Mutex<GithubState>,
}

fn answer(status: u16, body: &Value) -> crate::http::Response {
    crate::http::Response {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

/// One page of a commit's counted list, as GitHub pages it.
fn paged(
    lists: &BTreeMap<String, Vec<Value>>,
    sha: &str,
    query: &str,
    key: &str,
) -> crate::http::Response {
    let arg = |k: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(k))
            .and_then(|v| v.parse::<usize>().ok())
    };
    let per = arg("per_page=").unwrap_or(30).max(1);
    let page = arg("page=").unwrap_or(1).max(1);
    let all = lists.get(sha).cloned().unwrap_or_default();
    let items: Vec<Value> = all
        .iter()
        .skip((page - 1) * per)
        .take(per)
        .cloned()
        .collect();
    answer(
        200,
        &serde_json::json!({ "total_count": all.len(), key: items }),
    )
}

/// What one of a pull request's lists holds, as GitHub's JSON.
fn listed(lists: &BTreeMap<u64, Vec<Value>>, n: Option<u64>) -> crate::http::Response {
    let list = n.and_then(|n| lists.get(&n).cloned()).unwrap_or_default();
    answer(200, &Value::from(list))
}

fn pull_json(p: &FakePull) -> Value {
    serde_json::json!({
        "number": p.number, "title": p.title, "body": p.body, "state": p.state,
        "html_url": format!("https://github.example/pull/{}", p.number),
        "user": { "login": "dispatch-bot" },
        "head": { "ref": p.head, "sha": p.head_sha }, "base": { "ref": p.base },
        "merged_at": if p.merged { Value::from("2026-11-12T00:00:00Z") } else { Value::Null },
        "merge_commit_sha": p.merge_sha,
    })
}

impl FakeGithub {
    pub fn state(&self) -> std::sync::MutexGuard<'_, GithubState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn id(s: &mut GithubState) -> u64 {
        s.next_id += 1;
        s.next_id
    }

    /// A person merges pull request `number` on GitHub.
    pub fn merge(&self, number: u64) {
        let mut s = self.state();
        if let Some(p) = s.pulls.iter_mut().find(|p| p.number == number) {
            p.state = "closed".into();
            p.merged = true;
            p.merge_sha = Some(format!("{:040x}", 0xfeed_u64 + number));
        }
    }

    /// A person closes it without merging.
    pub fn close(&self, number: u64) {
        let mut s = self.state();
        if let Some(p) = s.pulls.iter_mut().find(|p| p.number == number) {
            p.state = "closed".into();
        }
    }

    /// A person reviews it: `CHANGES_REQUESTED`, `COMMENTED` or `APPROVED`.
    pub fn review(&self, number: u64, state: &str, body: &str, author: &str) {
        let mut s = self.state();
        let id = Self::id(&mut s);
        s.reviews
            .entry(number)
            .or_default()
            .push(serde_json::json!({
            "id": id, "state": state, "body": body, "user": { "login": author },
            "author_association": "COLLABORATOR" }));
    }

    /// A person comments on a line of its diff.
    pub fn line_comment(&self, number: u64, path: &str, line: u64, body: &str, author: &str) {
        let mut s = self.state();
        let id = Self::id(&mut s);
        s.line_comments
            .entry(number)
            .or_default()
            .push(serde_json::json!({
            "id": id, "path": path, "line": line, "body": body, "user": { "login": author },
            "author_association": "COLLABORATOR" }));
    }

    /// A person with write access comments in its conversation.
    pub fn comment(&self, number: u64, body: &str, author: &str) {
        self.comment_as(number, body, author, "COLLABORATOR");
    }

    /// Someone without write access comments in its conversation, as anyone
    /// can on a public repository.
    pub fn outsider_comment(&self, number: u64, body: &str, author: &str) {
        self.comment_as(number, body, author, "NONE");
    }

    fn comment_as(&self, number: u64, body: &str, author: &str, association: &str) {
        let mut s = self.state();
        let id = Self::id(&mut s);
        s.comments
            .entry(number)
            .or_default()
            .push(serde_json::json!({
            "id": id, "body": body, "user": { "login": author },
            "author_association": association }));
    }

    /// Someone pushes `sha` to its branch.
    pub fn push(&self, number: u64, sha: &str) {
        let mut s = self.state();
        if let Some(p) = s.pulls.iter_mut().find(|p| p.number == number) {
            sha.clone_into(&mut p.head_sha);
        }
    }

    /// A commit status on `sha`: `success`, `pending`, `failure` or `error`.
    pub fn status(&self, sha: &str, state: &str) {
        self.state()
            .statuses
            .entry(sha.to_owned())
            .or_default()
            .push(serde_json::json!({ "state": state, "context": "ci" }));
    }

    /// A check run on `sha`: its `status` and, once completed, `conclusion`.
    pub fn check_run(&self, sha: &str, status: &str, conclusion: Option<&str>) {
        self.state()
            .check_runs
            .entry(sha.to_owned())
            .or_default()
            .push(serde_json::json!({ "status": status, "conclusion": conclusion }));
    }

    pub fn pull(&self, number: u64) -> Option<FakePull> {
        self.state()
            .pulls
            .iter()
            .find(|p| p.number == number)
            .cloned()
    }

    fn open(s: &mut GithubState, body: &Value) -> crate::http::Response {
        let text = |k: &str| body[k].as_str().unwrap_or("").to_owned();
        if s.pulls
            .iter()
            .any(|p| p.state == "open" && p.head == text("head"))
        {
            return answer(
                422,
                &serde_json::json!({ "message": "A pull request already exists" }),
            );
        }
        let number = Self::id(s);
        let p = FakePull {
            number,
            title: text("title"),
            body: text("body"),
            head: text("head"),
            base: text("base"),
            head_sha: String::new(),
            state: "open".into(),
            merged: false,
            merge_sha: None,
        };
        s.pulls.push(p.clone());
        answer(201, &pull_json(&p))
    }

    fn merged(
        s: &mut GithubState,
        n: Option<u64>,
        method: &str,
        sha: &str,
    ) -> crate::http::Response {
        let head = s
            .pulls
            .iter()
            .find(|p| Some(p.number) == n)
            .map(|p| p.head_sha.clone());
        if head.is_some_and(|h| !h.is_empty() && !sha.is_empty() && h != sha) {
            return answer(
                409,
                &serde_json::json!({ "message": "Head branch was modified. Review and try the merge again." }),
            );
        }
        if let Some(why) = s.refuse_merge.take() {
            return answer(405, &serde_json::json!({ "message": why }));
        }
        if s.disallow.iter().any(|d| d == method) {
            return answer(
                405,
                &serde_json::json!({ "message": "Merge method not allowed" }),
            );
        }
        match s
            .pulls
            .iter_mut()
            .find(|p| Some(p.number) == n && p.state == "open")
        {
            Some(p) => {
                p.state = "closed".into();
                p.merged = true;
                let sha = format!("{:040x}", 0xbeef_u64 + p.number);
                p.merge_sha = Some(sha.clone());
                answer(200, &serde_json::json!({ "merged": true, "sha": sha }))
            }
            None => answer(
                405,
                &serde_json::json!({ "message": "Pull Request is not mergeable" }),
            ),
        }
    }

    /// Answer one request as GitHub would.
    pub fn handle(&self, req: &crate::http::Request) -> crate::http::Response {
        let Some(at) = req.url.find("/repos/") else {
            return answer(404, &serde_json::json!({ "message": "Not Found" }));
        };
        // `/repos/<owner>/<name>` and what follows.
        let rest = &req.url[at + "/repos/".len()..];
        let tail = rest.splitn(3, '/').nth(2).unwrap_or("");
        let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
        let body: Option<Value> = req
            .body
            .as_deref()
            .and_then(|b| serde_json::from_str(b).ok());
        let mut s = self.state();
        s.requests
            .push((req.method.to_owned(), format!("/{tail}"), body.clone()));
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let number = |i: usize| parts.get(i).and_then(|n| n.parse::<u64>().ok());
        let body = body.unwrap_or(Value::Null);
        let text = |k: &str| body[k].as_str().unwrap_or("").to_owned();
        match (req.method, parts.as_slice()) {
            ("GET", []) => {
                let allows = |m: &str| !s.disallow.iter().any(|d| d == m);
                answer(
                    200,
                    &serde_json::json!({ "allow_merge_commit": allows("merge"),
                        "allow_squash_merge": allows("squash"), "allow_rebase_merge": allows("rebase") }),
                )
            }
            ("POST", ["pulls"]) => Self::open(&mut s, &body),
            ("GET", ["pulls"]) => {
                let head = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("head="))
                    .and_then(|h| h.split_once(':'))
                    .map(|(_, b)| b.to_owned());
                let list: Vec<Value> = s
                    .pulls
                    .iter()
                    .filter(|p| p.state == "open")
                    .filter(|p| head.as_ref().is_none_or(|h| *h == p.head))
                    .map(pull_json)
                    .collect();
                answer(200, &Value::from(list))
            }
            ("GET", ["pulls", _]) => {
                match number(1).and_then(|n| s.pulls.iter().find(|p| p.number == n)) {
                    Some(p) => answer(200, &pull_json(p)),
                    None => answer(404, &serde_json::json!({ "message": "Not Found" })),
                }
            }
            ("PATCH", ["pulls", _]) => {
                let n = number(1);
                match s.pulls.iter_mut().find(|p| Some(p.number) == n) {
                    Some(p) => {
                        if let Some(b) = body["body"].as_str() {
                            b.clone_into(&mut p.body);
                        }
                        let v = pull_json(p);
                        answer(200, &v)
                    }
                    None => answer(404, &serde_json::json!({ "message": "Not Found" })),
                }
            }
            ("PUT", ["pulls", _, "merge"]) => {
                Self::merged(&mut s, number(1), &text("merge_method"), &text("sha"))
            }
            ("GET", ["pulls", _, "reviews"]) => listed(&s.reviews, number(1)),
            ("GET", ["pulls", _, "comments"]) => listed(&s.line_comments, number(1)),
            ("GET", ["issues", _, "comments"]) => listed(&s.comments, number(1)),
            ("GET", ["commits", sha, "status"]) => paged(&s.statuses, sha, query, "statuses"),
            ("GET", ["commits", sha, "check-runs"]) => {
                paged(&s.check_runs, sha, query, "check_runs")
            }
            _ => answer(404, &serde_json::json!({ "message": "Not Found" })),
        }
    }
}

impl crate::http::Http for FakeGithub {
    fn send(&self, request: &crate::http::Request) -> Result<crate::http::Response> {
        Ok(self.handle(request))
    }
}

impl crate::http::Http for std::sync::Arc<FakeGithub> {
    fn send(&self, request: &crate::http::Request) -> Result<crate::http::Response> {
        Ok(self.handle(request))
    }
}
