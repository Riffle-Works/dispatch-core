//! The favourite methods' params, results and text.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::methods::view::personal::Record;

/// One favourite.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Favorite {
    pub id: String,
    /// `task`, `project`, `view`, `doc` or `folder`.
    pub kind: String,
    /// The task, project, view or doc it points at; none for a folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The project a task, doc or team view is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// A folder's name, or a label for the favourite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The folder it is in; none at the top level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Its place among its folder's favourites, smallest first.
    pub order: f64,
}

impl Favorite {
    pub fn from_record(r: &Record) -> Favorite {
        let text = |k: &str| r.value[k].as_str().map(str::to_owned);
        Favorite {
            id: r.id.clone(),
            kind: text("kind").unwrap_or_default(),
            target: text("target"),
            project: text("project"),
            name: text("name"),
            folder: text("folder"),
            order: r.value["order"].as_f64().unwrap_or(0.0),
        }
    }

    /// What is stored: everything but the id.
    pub fn value(&self) -> Value {
        json!({
            "kind": self.kind,
            "target": self.target,
            "project": self.project,
            "name": self.name,
            "folder": self.folder,
            "order": self.order,
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AddParams {
    /// `task`, `project`, `view`, `doc` or `folder`.
    pub kind: String,
    /// The task, project, view or doc id; none for a folder.
    pub target: Option<String>,
    /// The project a task, doc or team view is in. The CLI fills in the
    /// working directory.
    pub project: Option<String>,
    /// A folder's name, or a label.
    pub name: Option<String>,
    /// Put it in this folder (a favourite id).
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MoveParams {
    pub id: String,
    /// Put it just before this favourite.
    pub before: Option<String>,
    /// Put it just after this favourite.
    pub after: Option<String>,
    /// Move it into this folder; empty for the top level.
    pub folder: Option<String>,
    /// Rename it (a folder's name, or a label).
    pub name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IdParams {
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FavoriteList {
    /// The top level in order, each folder followed by its own.
    pub favorites: Vec<Favorite>,
}

pub fn render_one(v: &Value) -> String {
    let what = v["name"]
        .as_str()
        .or_else(|| v["target"].as_str())
        .unwrap_or("");
    let indent = if v["folder"].is_string() { "  " } else { "" };
    format!(
        "{indent}{}  {} {what}",
        v["id"].as_str().unwrap_or(""),
        v["kind"].as_str().unwrap_or("")
    )
}

pub fn render_list(v: &Value) -> String {
    let list = v["favorites"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if list.is_empty() {
        return "No favourites.".into();
    }
    list.iter().map(render_one).collect::<Vec<_>>().join("\n")
}
