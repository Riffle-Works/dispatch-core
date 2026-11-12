//! The planning methods' params and the results the planning crate does not
//! already shape.

use planning::assess::{Assessment, Status};
use planning::rubric::Rubric;
use planning::settings::{EstimateOption, Settings};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A project and, optionally, the day to plan for.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DayParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    pub project: String,
    /// The calendar day to plan for, `YYYY-MM-DD`; today in UTC by default.
    pub today: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProjectParams {
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ContainerParams {
    pub project: String,
    /// One container (initiative, project or milestone); all of them when
    /// left out.
    pub id: Option<String>,
    pub today: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WeekParams {
    pub project: String,
    /// Whose week, as tasks name them (`human:wyat`); yours by default.
    pub person: Option<String>,
    pub today: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DigestParams {
    pub project: String,
    pub today: Option<String>,
    /// Count changes from this moment, in milliseconds since the epoch; a
    /// day ago by default.
    pub since_ms: Option<i64>,
    /// Only the notices told to this person.
    pub person: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuditParams {
    pub project: String,
    pub today: Option<String>,
    /// Only warnings of this kind (`missing_estimate`, `over_allocated`, …).
    pub kind: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GraphParams {
    pub project: String,
    /// Only what is under this task or container, with the blockers outside
    /// it; the whole board when left out.
    pub root: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunsParams {
    pub project: String,
    /// At most this many, newest first (default 20).
    pub limit: Option<u32>,
}

/// The project's planning settings, as its config resolves them.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub settings: Settings,
    /// The estimates a task may take on the project's scale.
    pub estimate_options: Vec<EstimateOption>,
}

/// A container with its dates, lead and standing.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContainerView {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub status: String,
    /// The status's workflow type.
    pub state: String,
    /// A project's lead; any container's assignee.
    pub lead: Option<String>,
    pub project: Option<String>,
    pub initiative: Option<String>,
    pub start: Option<String>,
    pub due: Option<String>,
    pub assessment: Assessment,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Containers {
    pub today: String,
    /// Initiatives, then projects in timeline order, then milestones in
    /// display order.
    pub containers: Vec<ContainerView>,
}

/// A milestone's rubric.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneRubric {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub due: Option<String>,
    pub status: Status,
    pub rubric: Rubric,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rubrics {
    pub today: String,
    /// Milestones in display order.
    pub milestones: Vec<MilestoneRubric>,
}
