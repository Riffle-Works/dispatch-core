//! What a cutover reads from a tracker, as plain data.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Export {
    /// The team's key, such as `DIS`.
    pub key: String,
    pub name: String,
    pub people: Vec<Person>,
    pub labels: Vec<Label>,
    pub states: Vec<State>,
    pub cycles: Vec<Cycle>,
    pub initiatives: Vec<Initiative>,
    pub issues: Vec<Issue>,
    /// The team's documents: those on the team, its cycles, its projects
    /// and initiatives, and their pages.
    pub documents: Vec<Document>,
    /// The team's Linear id.
    pub team_id: String,
    /// A nested list (comments, relations) stopped at a page: what was
    /// read is imported and the report says so.
    pub truncated: Vec<String>,
    /// The team's projects (Linear ids), so an initiative of one comes over
    /// even when none of the team's issues sits in it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// Lists Linear would not give (initiatives on a plan without them, a
    /// refused query): said in the import's errors, not silently empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<String>,
    /// Initiatives left in Linear because only other teams work on them, by
    /// name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others_initiatives: Vec<String>,
    /// Where it was read from when not Linear's API: `csv`. Such issues
    /// are linked as `csv:<id>`, so the Linear sync never pairs them, and
    /// their people carry no Linear id.
    pub source: Option<String>,
}

impl Export {
    /// Read from Linear's API, whose ids the sync pairs on.
    pub fn is_linear(&self) -> bool {
        self.source.is_none()
    }

    /// The word before an issue's id in its task's `external`.
    pub fn source_word(&self) -> &str {
        self.source.as_deref().unwrap_or("linear")
    }

    /// A task's `external` for an issue of this export.
    pub fn external_of(&self, issue_id: &str) -> String {
        format!("{}:{issue_id}", self.source_word())
    }

    /// The id a new task for an issue (or initiative) of this export takes.
    pub fn task_of(&self, issue_id: &str) -> String {
        if self.is_linear() {
            return format!("lin-{issue_id}");
        }
        format!("{}-{}", self.source_word(), slug(issue_id))
    }

    /// The id a new label of this export takes.
    pub fn label_of(&self, label_id: &str) -> String {
        if self.is_linear() {
            return format!("l-lin-{label_id}");
        }
        format!("l-{}-{}", self.source_word(), slug(label_id))
    }
}

/// Lower case letters, digits and `-`, from any text.
fn slug(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub email: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Label {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub description: Option<String>,
    pub is_group: bool,
    /// The group's id.
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub name: String,
    /// `triage`, `backlog`, `unstarted`, `started`, `completed`, `canceled`.
    #[serde(rename = "type")]
    pub kind: String,
    pub color: Option<String>,
    pub description: Option<String>,
    pub position: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Cycle {
    pub number: u64,
    pub name: Option<String>,
    pub description: Option<String>,
    /// RFC 3339.
    pub starts_at: String,
    pub ends_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Initiative {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// The ids of the projects directly in it (a sub-initiative's are its
    /// own).
    pub projects: Vec<String>,
    /// The initiative it is under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// `Proposed`, `Planned`, `Active`, `Completed` or `Canceled`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_date: Option<String>,
    /// The team that leads it; none is the workspace's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lead_team: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Issue {
    pub id: String,
    /// `DIS-123`.
    pub identifier: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub description: String,
    /// 0 none, 1 urgent … 4 low.
    pub priority: i64,
    pub estimate: Option<f64>,
    pub due_date: Option<String>,
    pub state: String,
    pub assignee: Option<String>,
    pub creator: Option<String>,
    /// Label names.
    pub labels: Vec<String>,
    /// The parent issue's id.
    pub parent: Option<String>,
    pub project: Option<String>,
    pub milestone: Option<String>,
    pub cycle: Option<u64>,
    pub created_at: String,
    pub archived_at: Option<String>,
    pub relations: Vec<Relation>,
    pub attachments: Vec<Attachment>,
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Relation {
    /// `blocks`, `related` or `duplicate`, from this issue's side.
    #[serde(rename = "type")]
    pub kind: String,
    pub issue: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Attachment {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Comment {
    pub id: String,
    pub body: String,
    /// The writer's user id; `None` for an integration or a deleted user.
    pub user: Option<String>,
    /// Their name as Linear showed it, for one who is not a person here.
    pub user_name: Option<String>,
    pub created_at: String,
    /// The comment it replies to.
    pub parent: Option<String>,
    /// Each emoji and how many reacted with it.
    pub reactions: Vec<(String, u64)>,
}

/// A Linear document. It belongs to one container (a team, a cycle, a
/// project or an initiative) and may be a page of another document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Document {
    pub id: String,
    pub title: String,
    /// Markdown.
    pub content: String,
    pub url: String,
    /// The document it is a page of.
    pub parent: Option<String>,
    /// Its place among its siblings (`subDocumentSortOrder` for a page,
    /// `sortOrder` otherwise): lower first.
    pub sort_order: f64,
    pub project: Option<String>,
    pub initiative: Option<String>,
    /// Its team, or its cycle's team.
    pub team: Option<String>,
    /// Its cycle's number.
    pub cycle: Option<u64>,
}
