//! The view methods' params, results and text.

use home::query::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who sees a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// Yours: on your machines only.
    Personal,
    /// The project's: every teammate's.
    Team,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory. A team view needs one; a personal view without one (or
    /// with `everywhere`) runs over every project.
    pub project: Option<String>,
    /// A personal view runs over every project you can read.
    #[serde(default)]
    pub everywhere: bool,
    pub name: String,
    /// `personal` (the default) or `team`.
    pub scope: Option<Scope>,
    /// The filter as words, as `task.query` takes it.
    pub q: Option<String>,
    /// The whole query: filter, sort, group, sub-group, ... as `task.query`
    /// takes them. `q` replaces its words.
    pub query: Option<Query>,
    /// How to show it (list or board, properties shown, ...): the app's own
    /// JSON object.
    pub display: Option<Value>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
    /// The id to use; default a new `v-…`.
    pub id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetParams {
    /// Where to look for a team view; default every project.
    pub project: Option<String>,
    pub id: String,
    pub name: Option<String>,
    /// New words for the query's filter.
    pub q: Option<String>,
    /// A new query.
    pub query: Option<Query>,
    pub display: Option<Value>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct IdParams {
    /// Where to look for a team view; default every project.
    pub project: Option<String>,
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunParams {
    /// Where to look for a team view; default every project.
    pub project: Option<String>,
    pub id: String,
    /// At most this many tasks; counts still take every match.
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ViewListParams {
    /// Team views of this project only; default every project's.
    pub project: Option<String>,
}

/// One view.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ViewEntry {
    pub id: String,
    pub scope: Scope,
    /// The project it runs over; none for a personal view over every one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub name: String,
    /// Everything saved: name, query, display, owner, icon, colour.
    pub value: Value,
    pub updated_ms: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ViewList {
    pub views: Vec<ViewEntry>,
}

pub fn render_one(v: &Value) -> String {
    let scope = v["scope"].as_str().unwrap_or("");
    let q = &v["value"]["query"];
    let words = q["q"].as_str().unwrap_or("");
    format!(
        "{}  {}  ({scope}){}",
        v["id"].as_str().unwrap_or(""),
        v["name"].as_str().unwrap_or(""),
        if words.is_empty() {
            String::new()
        } else {
            format!("  {words}")
        }
    )
}

pub fn render_list(v: &Value) -> String {
    let views = v["views"].as_array().map(Vec::as_slice).unwrap_or_default();
    if views.is_empty() {
        return "No views.".into();
    }
    views.iter().map(render_one).collect::<Vec<_>>().join("\n")
}
