//! The task methods' params, results and events.

use std::collections::BTreeMap;

use home::model::Fields;
use home::next::Ranked;
use home::rules::ReleaseReason;
use home::{Claim, ClaimOverlap, FieldState, Record};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A task as the API shows it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub project: String,
    pub id: String,
    /// The task's key, such as `DIS-123`: the project's key and the task's
    /// `number`. Absent for a container or a task made before keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Every field's value, by name.
    pub fields: Fields,
    /// Every field's rev: the board seq that last set it. Send these back as
    /// `base` on `task.set` to be told if someone changed a field since.
    pub revs: BTreeMap<String, u64>,
    /// Appended records, oldest first. Empty in lists.
    pub records: Vec<Record>,
    /// True when what is shown includes a change made here that the
    /// project's home (on another machine) has not sequenced yet.
    pub pending: bool,
    /// The tasks this one blocks: those naming it in `blockedBy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
    /// Its sub-issues (tasks whose `parent` it is): how many, how many done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_issues: Option<home::rules::relations::Progress>,
}

impl TaskView {
    /// The same view with what is read from the rest of the board: the
    /// tasks it blocks and its sub-issue progress.
    #[must_use]
    pub fn related(mut self, board: &home::Board, model: &home::model::StatusModel) -> TaskView {
        self.blocks = home::rules::relations::blocks(board, &self.id);
        self.sub_issues = home::rules::relations::progress(board, model, &self.id);
        self
    }

    /// [`TaskView::related`] read from an index of the whole board, for
    /// views of many tasks.
    #[must_use]
    pub fn related_in(mut self, index: &home::rules::relations::Related) -> TaskView {
        self.blocks = index.blocks(&self.id);
        self.sub_issues = index.progress(&self.id);
        self
    }
}

/// `key` is the project's key (`DIS`).
pub fn view(
    project: &str,
    key: &str,
    id: &str,
    task: &home::Task,
    with_records: bool,
    pending: bool,
) -> TaskView {
    TaskView {
        project: project.to_owned(),
        id: id.to_owned(),
        key: home::model::keys::number_of(task).map(|n| home::model::keys::format_key(key, n)),
        fields: task
            .fields
            .iter()
            .map(|(k, f)| (k.clone(), f.value.clone()))
            .collect(),
        revs: task
            .fields
            .iter()
            .map(|(k, f)| (k.clone(), f.rev))
            .collect(),
        records: if with_records {
            task.records.clone()
        } else {
            Vec::new()
        },
        pending,
        blocks: Vec::new(),
        sub_issues: None,
    }
}

// ---- params ----

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateParams {
    /// The project: its id, name or folder (or any path inside it). The CLI
    /// fills in the working directory.
    pub project: String,
    pub title: String,
    /// The description, in Markdown.
    pub body: Option<String>,
    pub status: Option<String>,
    /// `task` (the default), `milestone`, `project` or `initiative`.
    pub kind: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    pub priority: Option<String>,
    pub parent: Option<String>,
    pub labels: Option<Vec<String>>,
    pub blocked_by: Option<Vec<String>>,
    /// Paths the work is expected to change; `dir/**` covers a folder.
    pub writes: Option<Vec<String>>,
    pub assignee: Option<String>,
    /// Any other task fields, by name.
    pub fields: Option<Fields>,
    /// The id to use. Taken ids are renamed and the answer says so.
    pub id: Option<String>,
    /// A command id; sending the same one again is applied once.
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GetParams {
    pub project: String,
    /// The task's id or key (`DIS-123`).
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ListParams {
    pub project: String,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub parent: Option<String>,
    pub label: Option<String>,
    pub assignee: Option<String>,
    pub milestone: Option<String>,
    /// Include done and canceled tasks (left out by default).
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetParams {
    pub project: String,
    pub id: String,
    pub status: Option<String>,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    /// Any task fields, by name.
    pub fields: Option<Fields>,
    /// Per field, the rev you last saw. A field changed since is not applied
    /// and comes back in `stale` with what won.
    pub base: Option<BTreeMap<String, u64>>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CommentParams {
    pub project: String,
    pub id: String,
    pub text: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AppendParams {
    pub project: String,
    pub id: String,
    /// `comment`, `finding`, `ledger` or `evidence`.
    pub kind: String,
    /// The record, as JSON.
    pub entry: Value,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RemoveParams {
    pub project: String,
    /// The task's id or key (`DIS-123`).
    pub id: String,
    /// Remove it for good instead of moving it to the trash.
    #[serde(default)]
    pub purge: bool,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ClaimParams {
    pub project: String,
    pub id: String,
    /// Who holds it: a session id, or a name.
    pub holder: String,
    /// Paths the holder expects to change. Advisory: another claim declaring
    /// an overlapping path is reported in `overlaps`, never refused. None: the
    /// claim holds only its task.
    pub writes: Option<Vec<String>>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReleaseParams {
    pub project: String,
    pub id: String,
    pub holder: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NextParams {
    pub project: String,
    /// At most this many (default 10).
    pub limit: Option<u32>,
}

// ---- results ----

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    pub task: TaskView,
    /// Set when the id asked for was taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetResult {
    pub task: TaskView,
    /// Fields not applied because someone changed them since your `base`.
    pub stale: BTreeMap<String, FieldState>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    pub tasks: Vec<TaskView>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    pub id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Released {
    pub id: String,
    pub holder: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NextList {
    pub tasks: Vec<Ranked>,
}

// ---- events (each carries the project) ----

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskFieldsEvent {
    pub project: String,
    pub id: String,
    /// The board seq of this change; it is each field's new rev.
    pub rev: u64,
    pub actor: String,
    /// The task's key (`DIS-123`) on `task.created`, when it has a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub fields: Fields,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskAppendedEvent {
    pub project: String,
    pub id: String,
    pub record: Record,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskRemovedEvent {
    pub project: String,
    pub id: String,
    pub rev: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClaimGrantedEvent {
    pub project: String,
    pub claim: Claim,
    /// Other claims whose declared paths overlap this one's: those tasks may
    /// conflict when they merge. Information only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<ClaimOverlap>,
}

/// A granted claim, with the other claims its declared paths overlap.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Claimed {
    #[serde(flatten)]
    pub claim: Claim,
    /// Other claims whose declared paths overlap this one's: those tasks may
    /// conflict when they merge. Information only.
    pub overlaps: Vec<ClaimOverlap>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClaimReleasedEvent {
    pub project: String,
    pub task: String,
    pub holder: String,
    pub reason: ReleaseReason,
    pub rev: u64,
}

/// A claim as a snapshot lists it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectClaim {
    pub project: String,
    #[serde(flatten)]
    pub claim: Claim,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeMovedEvent {
    pub project: String,
    /// The core that is now the project's home, by machine id, and the
    /// project's id there.
    pub home: home::HomeAt,
    pub rev: u64,
}
