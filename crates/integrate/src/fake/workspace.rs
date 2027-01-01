//! The fake tracker as Linear's workspace, and acting as a person.

use serde_json::Value;

use super::FakeTracker;
use crate::linear::export::Initiative;
use crate::merge::Values;
use crate::tracker::{Comment, ErrorKind, Issue, Remark, Result, Tracker, TrackerError};
use crate::workspace::{
    Container, ContainerKind, Counts, DocTarget, Document, TeamCount, Viewer, Workspace,
};

/// The same fake, as a person's token: what it writes is recorded as
/// theirs.
#[derive(Debug)]
pub struct FakeAs<'a> {
    pub fake: &'a FakeTracker,
    pub who: String,
}

impl FakeTracker {
    /// This tracker as `who`'s own token.
    pub fn as_person(&self, who: &str) -> FakeAs<'_> {
        FakeAs {
            fake: self,
            who: who.to_owned(),
        }
    }

    /// A person makes a project or milestone on the service.
    pub fn open_container(
        &self,
        kind: ContainerKind,
        title: &str,
        project: Option<&str>,
    ) -> String {
        let n = self.containers.borrow().len() + 1;
        let id = format!("c{n:07x}-0000-4000-8000-000000000000");
        let at = self.tick();
        let mut values = Values::new();
        values.insert("title".into(), Value::from(title));
        values.insert("body".into(), Value::from(""));
        if let Some(p) = project {
            values.insert("project".into(), Value::from(p));
        }
        self.containers.borrow_mut().insert(
            id.clone(),
            Container {
                id: id.clone(),
                kind,
                project: project.map(str::to_owned),
                updated_at: at,
                values,
                archived: false,
            },
        );
        id
    }

    /// A person edits a project or milestone on the service.
    pub fn edit_container(&self, id: &str, field: &str, value: Value) {
        let at = self.tick();
        let mut all = self.containers.borrow_mut();
        let c = all.get_mut(id).expect("a container");
        c.values.insert(field.to_owned(), value);
        c.updated_at = at;
    }
}

impl FakeAs<'_> {
    fn acting<T>(&self, f: impl FnOnce(&FakeTracker) -> T) -> T {
        let before = self.fake.acting.replace(self.who.clone());
        let out = f(self.fake);
        *self.fake.acting.borrow_mut() = before;
        out
    }
}

impl Tracker for FakeAs<'_> {
    fn provider(&self) -> crate::tracker::Provider {
        self.fake.provider
    }
    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>> {
        self.acting(|f| f.changed_since(since))
    }
    fn get(&self, ids: &[String]) -> Result<Vec<Issue>> {
        self.acting(|f| f.get(ids))
    }
    fn create(&self, values: &Values) -> Result<Issue> {
        self.acting(|f| f.create(values))
    }
    fn update(&self, id: &str, values: &Values) -> Result<Issue> {
        self.acting(|f| f.update(id, values))
    }
    fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        self.acting(|f| f.comments(id))
    }
    fn comments_since(&self, since: &str) -> Result<Option<Vec<Remark>>> {
        self.acting(|f| f.comments_since(since))
    }
    fn add_comment(&self, id: &str, body: &str) -> Result<Comment> {
        self.acting(|f| f.add_comment(id, body))
    }
    fn ensure_labels(&self, names: &[String]) -> Result<Vec<String>> {
        self.acting(|f| f.ensure_labels(names))
    }
}

fn closed(issue: &Issue, state: &str) -> bool {
    !issue.archived && issue.values.get("status").and_then(Value::as_str) == Some(state)
}

impl Workspace for FakeTracker {
    fn viewer(&self) -> Result<Viewer> {
        self.call("viewer")?;
        Ok(self.viewer.borrow().clone())
    }

    /// One team: every issue not archived is active; `Done` is completed
    /// and `Canceled` canceled.
    fn counts(&self) -> Result<Counts> {
        self.call("counts")?;
        let issues = self.issues.borrow();
        let count = |f: &dyn Fn(&Issue) -> bool| issues.values().filter(|i| f(i)).count() as u64;
        Ok(Counts {
            teams: vec![TeamCount {
                id: "team-1".into(),
                name: "Engineering".into(),
                active: count(&|i| !i.archived),
                completed: count(&|i| closed(i, "Done")),
                canceled: count(&|i| closed(i, "Canceled")),
            }],
            free: *self.free.borrow(),
            truncated: false,
        })
    }

    fn containers(&self) -> Result<Vec<Container>> {
        self.call("containers")?;
        Ok(self.containers.borrow().values().cloned().collect())
    }

    fn initiatives(&self) -> Result<Vec<Initiative>> {
        self.call("initiatives")?;
        Ok(self.initiatives.borrow().clone())
    }

    fn create_container(
        &self,
        kind: ContainerKind,
        project: Option<&str>,
        values: &Values,
    ) -> Result<Container> {
        self.call("create_container")?;
        if kind == ContainerKind::Milestone && project.is_none() {
            return Err(TrackerError::new(
                ErrorKind::Api,
                "a milestone needs a project",
            ));
        }
        let title = values.get("title").and_then(Value::as_str).unwrap_or("");
        let id = self.open_container(kind, title, project);
        let mut all = self.containers.borrow_mut();
        let c = all.get_mut(&id).expect("just made");
        c.values.extend(values.clone());
        if kind == ContainerKind::Milestone {
            c.values.insert("project".into(), Value::from(project));
        }
        Ok(c.clone())
    }

    fn update_container(
        &self,
        _kind: ContainerKind,
        id: &str,
        values: &Values,
    ) -> Result<Container> {
        self.call("update_container")?;
        let at = self.tick();
        let mut all = self.containers.borrow_mut();
        let c = all
            .get_mut(id)
            .ok_or_else(|| TrackerError::new(ErrorKind::Api, "no such container"))?;
        if let Some(p) = values.get("project").and_then(Value::as_str) {
            c.project = Some(p.to_owned());
        }
        c.values.extend(values.clone());
        c.updated_at = at;
        Ok(c.clone())
    }

    fn create_document(&self, title: &str, content: &str, target: &DocTarget) -> Result<Document> {
        self.call("create_document")?;
        let n = self.documents.borrow().len() + 1;
        let doc = Document {
            id: format!("d{n:07x}-0000-4000-8000-000000000000"),
            url: format!("https://example.invalid/doc/{n}"),
        };
        self.documents.borrow_mut().push((
            doc.clone(),
            title.to_owned(),
            content.to_owned(),
            target.clone(),
        ));
        Ok(doc)
    }

    fn search(&self, text: &str) -> Result<Vec<Issue>> {
        self.call("search")?;
        let text = text.to_lowercase();
        Ok(self
            .issues
            .borrow()
            .values()
            .filter(|i| {
                i.values
                    .get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.to_lowercase().contains(&text))
            })
            .cloned()
            .collect())
    }

    fn by_key(&self, key: &str) -> Result<Option<Issue>> {
        self.call("by_key")?;
        Ok(self
            .issues
            .borrow()
            .values()
            .find(|i| i.key == key)
            .cloned())
    }

    fn state_names(&self) -> Result<Vec<String>> {
        self.call("state_names")?;
        Ok(["Todo", "In Progress", "In Review", "Done", "Canceled"]
            .map(String::from)
            .to_vec())
    }
}

impl Workspace for FakeAs<'_> {
    fn viewer(&self) -> Result<Viewer> {
        self.acting(Workspace::viewer)
    }
    fn counts(&self) -> Result<Counts> {
        self.acting(Workspace::counts)
    }
    fn containers(&self) -> Result<Vec<Container>> {
        self.acting(Workspace::containers)
    }
    fn initiatives(&self) -> Result<Vec<Initiative>> {
        self.acting(Workspace::initiatives)
    }
    fn create_container(
        &self,
        kind: ContainerKind,
        project: Option<&str>,
        values: &Values,
    ) -> Result<Container> {
        self.acting(|f| f.create_container(kind, project, values))
    }
    fn update_container(
        &self,
        kind: ContainerKind,
        id: &str,
        values: &Values,
    ) -> Result<Container> {
        self.acting(|f| f.update_container(kind, id, values))
    }
    fn create_document(&self, title: &str, content: &str, target: &DocTarget) -> Result<Document> {
        self.acting(|f| f.create_document(title, content, target))
    }
    fn search(&self, text: &str) -> Result<Vec<Issue>> {
        self.acting(|f| f.search(text))
    }
    fn by_key(&self, key: &str) -> Result<Option<Issue>> {
        self.acting(|f| f.by_key(key))
    }
    fn state_names(&self) -> Result<Vec<String>> {
        self.acting(Workspace::state_names)
    }
}
