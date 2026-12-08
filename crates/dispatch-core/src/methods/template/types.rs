//! The template methods' params, results and text.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    pub project: String,
    /// The template's id or name; leave out for the default.
    pub id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateParams {
    pub project: String,
    pub name: String,
    /// The new task's fields: `title` (`{date}` becomes the day it is made),
    /// `body`, `labels`, `priority`, `estimate`, any task field.
    pub fields: Map<String, Value>,
    pub description: Option<String>,
    /// Sub-tasks, each its fields (with a `title`).
    pub children: Option<Vec<Value>>,
    /// The template `template.use` takes when none is named.
    #[serde(default)]
    pub default: bool,
    /// Make a task on a schedule: `{every: day|week|month, on?, start?}`.
    /// `on` is a weekday for a week, a day of the month for a month.
    pub schedule: Option<Value>,
    /// The id to use; default a new `tp-…`.
    pub id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetParams {
    pub project: String,
    /// The template's id or name.
    pub id: String,
    pub name: Option<String>,
    pub fields: Option<Map<String, Value>>,
    pub description: Option<String>,
    pub children: Option<Vec<Value>>,
    pub default: Option<bool>,
    /// A new schedule, or `null` to stop it recurring.
    #[serde(default, deserialize_with = "some_value")]
    #[schemars(with = "Option<Value>")]
    pub schedule: Option<Value>,
}

/// A present key, `null` included, is `Some`.
fn some_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UseParams {
    pub project: String,
    /// The template's id or name; leave out for the default.
    pub template: Option<String>,
    /// The new task's title, in place of the template's.
    pub title: Option<String>,
    /// Fields laid over the template's.
    pub fields: Option<Map<String, Value>>,
    /// Put the new task under this one.
    pub parent: Option<String>,
    /// A command id; sending the same one again creates once.
    pub cid: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateEntry {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub fields: Value,
    pub children: Vec<Value>,
    pub default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Value>,
    /// The last day the schedule made a task for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
}

impl TemplateEntry {
    pub fn of(id: &str, v: &Value) -> TemplateEntry {
        let text = |k: &str| v[k].as_str().map(str::to_owned);
        TemplateEntry {
            id: id.to_owned(),
            name: text("name").unwrap_or_default(),
            description: text("description"),
            fields: v["fields"].clone(),
            children: v["children"].as_array().cloned().unwrap_or_default(),
            default: v["default"] == true,
            schedule: Some(v["schedule"].clone()).filter(|s| !s.is_null()),
            last_run: text("lastRun"),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TemplateList {
    pub templates: Vec<TemplateEntry>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Used {
    /// The task made.
    pub task: String,
    /// Its sub-tasks, in the template's order.
    pub children: Vec<String>,
}

pub fn render_one(v: &Value) -> String {
    let every = v["schedule"]["every"]
        .as_str()
        .map(|e| format!("  every {e}"))
        .unwrap_or_default();
    format!(
        "{}  {}{}{}  (+{} sub-tasks)",
        v["id"].as_str().unwrap_or(""),
        v["name"].as_str().unwrap_or(""),
        if v["default"] == true {
            "  default"
        } else {
            ""
        },
        every,
        v["children"].as_array().map_or(0, Vec::len)
    )
}

pub fn render_list(v: &Value) -> String {
    let lines: Vec<String> = v["templates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(render_one)
        .collect();
    if lines.is_empty() {
        return "No templates.".into();
    }
    lines.join("\n")
}
