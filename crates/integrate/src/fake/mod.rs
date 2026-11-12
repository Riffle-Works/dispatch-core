//! An in-memory tracker and board for tests: no network, no core.

mod workspace;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::engine::{Incoming, Local, LocalComment, LocalTask, iso};
use crate::merge::{Values, millis};
use crate::tracker::{Comment, ErrorKind, Issue, Provider, Result, Tracker, TrackerError};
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
    pub viewer: RefCell<Viewer>,
    /// The plan: `Some(true)` is Free.
    pub free: RefCell<Option<bool>>,
    /// Tokens the service refuses: every call acting as one of these
    /// fails as unauthorized.
    pub refuse: RefCell<BTreeSet<String>>,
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
            documents: RefCell::new(Vec::new()),
            viewer: RefCell::new(Viewer {
                id: "u-app".into(),
                name: "Dispatch".into(),
                organization_id: "org-1".into(),
                organization_name: "Acme".into(),
            }),
            free: RefCell::new(Some(true)),
            refuse: RefCell::new(BTreeSet::new()),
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
