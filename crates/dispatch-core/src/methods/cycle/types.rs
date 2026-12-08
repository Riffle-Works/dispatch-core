//! The cycle methods' params, results and text.

use std::fmt;

use home::cycles::Date;
use home::cycles::{Span, iso};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A cycle: its number, its id, or `current`, `next` or `previous`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Which {
    Number(u64),
    Word(String),
}

impl fmt::Display for Which {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Which::Number(n) => write!(f, "{n}"),
            Which::Word(w) => f.write_str(w),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    pub project: String,
    /// Include closed cycles.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    pub project: String,
    pub cycle: Which,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    pub project: String,
    pub cycle: Which,
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignParams {
    pub project: String,
    /// The task's id.
    pub task: String,
    /// The cycle; leave out to take the task out of its cycle.
    pub cycle: Option<Which>,
}

/// One cycle, with counts of its tasks. Canceled tasks are not counted.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CycleView {
    pub id: String,
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its first day.
    pub start: String,
    /// Its last day.
    pub end: String,
    /// `past`, `current` or `upcoming`.
    pub state: String,
    /// The timer closed it after it ended.
    pub closed: bool,
    /// How many unfinished tasks moved on when it closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rolled_over: Option<u64>,
    /// Tasks in it.
    pub scope: usize,
    pub started: usize,
    pub completed: usize,
    /// The ids of its tasks (`cycle.get` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<String>>,
}

impl CycleView {
    pub fn of(id: &str, v: &Value, span: &Span, today: Date) -> CycleView {
        let text = |k: &str| v[k].as_str().map(str::to_owned);
        let state = if span.end < today {
            "past"
        } else if span.start > today {
            "upcoming"
        } else {
            "current"
        };
        CycleView {
            id: id.to_owned(),
            number: span.number,
            name: text("name"),
            description: text("description"),
            start: iso(span.start),
            end: iso(span.end),
            state: state.into(),
            closed: span.closed,
            rolled_over: v["rolledOver"].as_u64(),
            scope: 0,
            started: 0,
            completed: 0,
            tasks: None,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CycleList {
    pub cycles: Vec<CycleView>,
}

pub fn render_one(v: &Value) -> String {
    if v.is_null() {
        return "No such cycle.".into();
    }
    format!(
        "Cycle {}{}  {} to {}  {}  {}/{} done",
        v["number"],
        v["name"]
            .as_str()
            .map(|n| format!(" {n}"))
            .unwrap_or_default(),
        v["start"].as_str().unwrap_or(""),
        v["end"].as_str().unwrap_or(""),
        v["state"].as_str().unwrap_or(""),
        v["completed"],
        v["scope"],
    )
}

pub fn render_list(v: &Value) -> String {
    let lines: Vec<String> = v["cycles"]
        .as_array()
        .into_iter()
        .flatten()
        .map(render_one)
        .collect();
    if lines.is_empty() {
        return "No cycles. Turn them on with a `cycles:` block in .dispatch/config.yml.".into();
    }
    lines.join("\n")
}
