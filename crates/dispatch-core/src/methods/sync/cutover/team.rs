//! A recorded Linear team for tests: the in-memory tracker for the pass,
//! and `fixtures/team.json` for the export. Nothing reaches Linear.

use integrate::fake::FakeTracker;
use integrate::linear::export::Export;
use integrate::merge::Values;
use integrate::tracker::{Comment, Issue, Provider, Remark, Result, State, Tracker};
use integrate::workspace::{
    Container, ContainerKind, Counts, DocTarget, Document, Viewer, Workspace,
};

pub fn recorded() -> Export {
    serde_json::from_str(include_str!(
        "../../../../../integrate/src/linear/fixtures/team.json"
    ))
    .unwrap()
}

/// The fake for every call, but `export` answers the recorded team, or
/// the export given.
pub struct Team(pub FakeTracker, pub Option<Export>);

impl Team {
    pub fn new() -> Team {
        Team(FakeTracker::new(Provider::Linear, kernel::now_ms()), None)
    }

    /// A team of `export`, whose issues the tracker also lists for the
    /// sync's pass.
    pub fn of(export: Export) -> Team {
        let fake = FakeTracker::new(Provider::Linear, kernel::now_ms());
        for i in &export.issues {
            let values: Values = [("title".to_owned(), i.title.clone().into())].into();
            fake.issues.borrow_mut().insert(
                i.id.clone(),
                Issue {
                    id: i.id.clone(),
                    key: i.identifier.clone(),
                    url: i.url.clone(),
                    updated_at: i.created_at.clone(),
                    values,
                    archived: false,
                    truncated: Vec::new(),
                },
            );
        }
        Team(fake, Some(export))
    }
}

impl Tracker for Team {
    fn provider(&self) -> Provider {
        self.0.provider()
    }
    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>> {
        self.0.changed_since(since)
    }
    fn get(&self, ids: &[String]) -> Result<Vec<Issue>> {
        self.0.get(ids)
    }
    fn create(&self, values: &Values) -> Result<Issue> {
        self.0.create(values)
    }
    fn update(&self, id: &str, values: &Values) -> Result<Issue> {
        self.0.update(id, values)
    }
    fn states(&self) -> Result<Vec<State>> {
        self.0.states()
    }
    fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        self.0.comments(id)
    }
    fn comments_since(&self, since: &str) -> Result<Option<Vec<Remark>>> {
        self.0.comments_since(since)
    }
    fn add_comment(&self, id: &str, body: &str) -> Result<Comment> {
        self.0.add_comment(id, body)
    }
}

impl Workspace for Team {
    fn viewer(&self) -> Result<Viewer> {
        self.0.viewer()
    }
    fn counts(&self) -> Result<Counts> {
        self.0.counts()
    }
    fn containers(&self) -> Result<Vec<Container>> {
        self.0.containers()
    }
    fn initiatives(&self) -> Result<Vec<integrate::linear::export::Initiative>> {
        self.0.initiatives()
    }
    fn create_container(
        &self,
        kind: ContainerKind,
        project: Option<&str>,
        values: &Values,
    ) -> Result<Container> {
        self.0.create_container(kind, project, values)
    }
    fn update_container(
        &self,
        kind: ContainerKind,
        id: &str,
        values: &Values,
    ) -> Result<Container> {
        self.0.update_container(kind, id, values)
    }
    fn create_document(&self, title: &str, content: &str, target: &DocTarget) -> Result<Document> {
        self.0.create_document(title, content, target)
    }
    fn search(&self, text: &str) -> Result<Vec<Issue>> {
        self.0.search(text)
    }
    fn by_key(&self, key: &str) -> Result<Option<Issue>> {
        self.0.by_key(key)
    }
    fn state_names(&self) -> Result<Vec<String>> {
        self.0.state_names()
    }
    fn export(&self) -> Result<Export> {
        Ok(self.1.clone().unwrap_or_else(recorded))
    }
}
