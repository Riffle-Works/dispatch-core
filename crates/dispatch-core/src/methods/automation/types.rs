//! What the `automation.*` methods take and answer.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::decide::DEFAULT_PER_HOUR;
use super::history::Firing;
use super::templates::Template;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ListParams {
    /// Project id or name.
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GetParams {
    pub project: String,
    /// The automation: its id or name.
    pub automation: String,
}

pub type RemoveParams = GetParams;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ApproveParams {
    pub project: String,
    /// The automation: its id or name.
    pub automation: String,
    /// The fingerprint you were shown (`automation.get`, or the Needs-you
    /// item): only that version is approved.
    pub fingerprint: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetParams {
    pub project: String,
    /// The automation to change, by id or name; a new one gets this id
    /// (or one is made) when none matches.
    pub id: Option<String>,
    /// Start from a built-in automation (`automation.templates`): `triage`,
    /// `sweep` or `doc-refresh`. The other fields given change it.
    pub template: Option<String>,
    pub name: Option<String>,
    /// What starts it: `{"on": "schedule", "cron": "0 2 * * *"}` (UTC),
    /// `{"on": "task.created"}`, `{"on": "task.triage"}`, `{"on":
    /// "task.status", "to": "done"}`, `{"on": "pr.opened"}`, `{"on":
    /// "pr.reviewComment"}`, `{"on": "pr.merged"}` or `{"on":
    /// "slack.message", "channel": "C…"}`.
    pub trigger: Option<Value>,
    /// What its Overseer turn should do.
    pub instructions: Option<String>,
    /// The Overseer actions its turns take without asking (as
    /// `overseer.grant` names them); anything else asks you.
    pub grants: Option<Vec<String>>,
    /// Whether its trigger fires it (a new one is enabled).
    pub enabled: Option<bool>,
    /// The most times its trigger fires it in an hour (default 4).
    pub max_per_hour: Option<u64>,
    /// The fingerprint you were shown (`automation.get`): if the
    /// automation changed since, nothing is written.
    pub fingerprint: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunParams {
    pub project: String,
    /// The automation: its id or name.
    pub automation: String,
    /// Record what its turn would do as planned actions; take none.
    pub dry_run: Option<bool>,
    /// Hold until the turn is over and answer with the firing as it ended
    /// (default: yes for a dry run, no otherwise).
    pub wait: Option<bool>,
    /// With `wait`: hold at most this long (default 600000, most 3600000).
    pub timeout_ms: Option<u64>,
    /// The fingerprint you were shown (`automation.get`): if the
    /// automation changed since, it does not fire.
    pub fingerprint: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryParams {
    pub project: String,
    /// Only this automation's firings: its id or name.
    pub automation: Option<String>,
    /// The most firings to answer (default 50, most 500).
    pub limit: Option<u32>,
}

/// One automation.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub trigger: Value,
    pub instructions: String,
    pub grants: Vec<String>,
    pub enabled: bool,
    pub max_per_hour: u64,
    /// The built-in automation it started from.
    pub template: Option<String>,
    /// Whether this machine approved it as it stands: only then does its
    /// trigger fire it here.
    pub approved: bool,
    /// What an approval covers (name, trigger, instructions, grants), as
    /// `automation.approve` takes it.
    pub fingerprint: String,
    /// Firings dropped (by the rate limit, or waiting on approval), and the
    /// latest reason.
    pub dropped: u64,
    pub last_dropped: Option<String>,
}

impl Entry {
    pub fn of(
        id: &str,
        v: &Value,
        dropped: u64,
        last_dropped: Option<String>,
        approved: bool,
    ) -> Entry {
        Entry {
            id: id.to_owned(),
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            trigger: v["trigger"].clone(),
            instructions: v["instructions"].as_str().unwrap_or_default().to_owned(),
            grants: super::fire::grants(v),
            enabled: v["enabled"] != false,
            max_per_hour: v["maxPerHour"].as_u64().unwrap_or(DEFAULT_PER_HOUR),
            template: v["template"].as_str().map(str::to_owned),
            approved,
            fingerprint: super::approval::fingerprint(v),
            dropped,
            last_dropped,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EntryList {
    pub automations: Vec<Entry>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Got {
    pub automation: Entry,
    /// Its latest firings, newest first.
    pub history: Vec<Firing>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FiringList {
    pub firings: Vec<Firing>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TemplateList {
    pub templates: Vec<Template>,
}
