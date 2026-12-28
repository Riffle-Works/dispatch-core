//! Linear beyond one team's issues: who a token belongs to, how full the
//! workspace is, its projects and milestones, documents, and looking an
//! issue up by key or text. Behind a trait, so the methods using it and
//! their tests never touch the network.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::linear::export::Initiative;
use crate::merge::Values;
use crate::tracker::{Issue, Result, Tracker};

/// The person (or app) a token acts as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Viewer {
    pub id: String,
    pub name: String,
    pub organization_id: String,
    pub organization_name: String,
}

/// One team's issues, as Linear counts them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamCount {
    pub id: String,
    pub name: String,
    /// Issues that are not archived: what a plan's limit counts.
    pub active: u64,
    /// Not archived and in a completed state: archiving them frees room.
    pub completed: u64,
    /// Not archived and in a canceled state.
    pub canceled: u64,
}

/// The workspace's teams and plan, as read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub teams: Vec<TeamCount>,
    /// `Some(true)` on the Free plan, `Some(false)` on a paid one, `None`
    /// when the plan could not be read.
    pub free: Option<bool>,
    /// A closed count stopped at the most it pages through.
    pub truncated: bool,
}

/// A Linear project or project milestone.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ContainerKind {
    Project,
    Milestone,
}

impl ContainerKind {
    /// The task kind it is on the board.
    pub fn task_kind(self) -> &'static str {
        match self {
            ContainerKind::Project => "project",
            ContainerKind::Milestone => "milestone",
        }
    }

    pub fn of_task_kind(kind: &str) -> Option<ContainerKind> {
        match kind {
            "project" => Some(ContainerKind::Project),
            "milestone" => Some(ContainerKind::Milestone),
            _ => None,
        }
    }

    /// A task's `external` for a container of this kind.
    pub fn external(self, id: &str) -> String {
        format!("linear-{}:{id}", self.task_kind())
    }
}

/// A container as the sync sees it: `title` and `body` values, and for a
/// milestone the project it sits in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Container {
    pub id: String,
    pub kind: ContainerKind,
    /// A milestone's project.
    pub project: Option<String>,
    pub updated_at: String,
    pub values: Values,
    pub archived: bool,
}

/// What a new Linear document is attached to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocTarget {
    Project(String),
    Issue(String),
}

/// A Linear document that was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: String,
    pub url: String,
}

/// Linear's workspace, as the Linear methods use it.
pub trait Workspace: Tracker {
    /// Who the token acts as.
    fn viewer(&self) -> Result<Viewer>;

    /// Every team's issue counts and the plan.
    fn counts(&self) -> Result<Counts>;

    /// The team's projects and their milestones, archived ones marked.
    fn containers(&self) -> Result<Vec<Container>>;

    /// Every initiative of the workspace the token may see.
    fn initiatives(&self) -> Result<Vec<Initiative>>;

    /// Make a project (`title`, `body`) or a milestone in `project`.
    fn create_container(
        &self,
        kind: ContainerKind,
        project: Option<&str>,
        values: &Values,
    ) -> Result<Container>;

    /// Change a container's `title` or `body`.
    fn update_container(&self, kind: ContainerKind, id: &str, values: &Values)
    -> Result<Container>;

    fn create_document(&self, title: &str, content: &str, target: &DocTarget) -> Result<Document>;

    /// The team's issues matching some text, at most 25.
    fn search(&self, text: &str) -> Result<Vec<Issue>>;

    /// One issue by its key (`ENG-12`), if the team has it.
    fn by_key(&self, key: &str) -> Result<Option<Issue>>;

    /// The team's workflow state names.
    fn state_names(&self) -> Result<Vec<String>>;

    /// Everything a cutover import brings: people, labels, states, cycles,
    /// initiatives and every issue with its relations and comments.
    fn export(&self) -> Result<crate::linear::export::Export> {
        Err(crate::tracker::TrackerError::new(
            crate::tracker::ErrorKind::Api,
            "this workspace cannot be exported",
        ))
    }
}
