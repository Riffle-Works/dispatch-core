//! The label methods' params, results and text.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ListParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    pub project: String,
    /// Include archived labels.
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateParams {
    pub project: String,
    pub name: String,
    /// A colour, such as `#e5484d`.
    pub color: Option<String>,
    pub description: Option<String>,
    /// The group it belongs to, by id or name.
    pub parent: Option<String>,
    /// Make a group that holds labels, rather than a label.
    #[serde(default)]
    pub group: bool,
    /// For a group: a task carries at most one of its labels.
    #[serde(default)]
    pub exclusive: bool,
    /// The id to use; default a new `l-…`.
    pub id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SetParams {
    pub project: String,
    /// The label's id or name.
    pub id: String,
    /// A new name; tasks carrying the old one are relabelled.
    pub name: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
    /// Move it into this group (id or name); empty to take it out.
    pub parent: Option<String>,
    /// For a group: whether a task carries at most one of its labels.
    pub exclusive: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ArchiveParams {
    pub project: String,
    /// The label's id or name.
    pub id: String,
    /// `false` brings it back. Default `true`.
    pub archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MergeParams {
    pub project: String,
    /// The label that goes: id or name (an unregistered name works too).
    pub from: String,
    /// The label that stays: id or name.
    pub into: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ApplyParams {
    pub project: String,
    /// The task's id.
    pub task: String,
    /// Labels to add, by name.
    pub add: Option<Vec<String>>,
    /// Labels to take off, by name.
    pub remove: Option<Vec<String>>,
}

/// One registered label or group.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LabelEntry {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The group it is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// A group, which holds labels.
    pub group: bool,
    /// A group whose labels a task carries at most one of.
    pub exclusive: bool,
    pub archived: bool,
    /// How many live tasks carry it.
    pub uses: usize,
}

impl LabelEntry {
    pub fn of(id: &str, v: &Value, uses: impl Fn(&str) -> usize) -> LabelEntry {
        let text = |k: &str| v[k].as_str().map(str::to_owned);
        let name = text("name").unwrap_or_default();
        let group = v["group"] == true;
        LabelEntry {
            id: id.to_owned(),
            uses: if group { 0 } else { uses(&name) },
            name,
            color: text("color"),
            description: text("description"),
            parent: text("parent"),
            group,
            exclusive: v["exclusive"] == true,
            archived: v["archived"] == true,
        }
    }
}

/// A name tasks carry that nobody registered.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Unregistered {
    pub name: String,
    pub uses: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct LabelList {
    /// Groups and labels, each group's labels after it by name.
    pub labels: Vec<LabelEntry>,
    pub unregistered: Vec<Unregistered>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Merged {
    /// The label every task now carries.
    pub into: String,
    /// The tasks relabelled.
    pub relabeled: Vec<String>,
}

pub fn render_one(v: &Value) -> String {
    let kind = if v["group"] == true {
        if v["exclusive"] == true {
            "group, one of"
        } else {
            "group"
        }
    } else {
        "label"
    };
    format!(
        "{}  {}  ({kind}{}){}",
        v["id"].as_str().unwrap_or(""),
        v["name"].as_str().unwrap_or(""),
        v["color"]
            .as_str()
            .map(|c| format!(", {c}"))
            .unwrap_or_default(),
        if v["archived"] == true {
            "  archived"
        } else {
            ""
        }
    )
}

pub fn render_list(v: &Value) -> String {
    let mut lines: Vec<String> = v["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| {
            let indent = if l["parent"].is_string() { "  " } else { "" };
            format!("{indent}{}  ×{}", render_one(l), l["uses"])
        })
        .collect();
    for u in v["unregistered"].as_array().into_iter().flatten() {
        lines.push(format!(
            "(unregistered) {}  ×{}",
            u["name"].as_str().unwrap_or(""),
            u["uses"]
        ));
    }
    if lines.is_empty() {
        return "No labels.".into();
    }
    lines.join("\n")
}
