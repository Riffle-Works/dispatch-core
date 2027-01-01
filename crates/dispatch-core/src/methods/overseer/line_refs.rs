//! What a `report` line of an Overseer conversation is about, by ids.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a `report` line is about, by ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LineRefs {
    /// A flag's kind (`gate`, `failed`, `pr`, ...), `session` for care's
    /// report of a session, or `command` for a command that ended.
    pub kind: String,
    /// What `overseer.answer` takes for it, for a flag; a command's terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// For care's report: `stalled`, `blocked` or `finished`. For a command:
    /// `exited`, `closed`, `lost` or `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// For a gate: its type, such as `tool-approval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_type: Option<String>,
    /// The choices `overseer.answer` takes for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// For an `ask` or `answer` (Main and a project's Overseer talking): the
    /// other side's conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// And the exchange's line there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// For an `ask`: Main asked in a turn answering its person's own words,
    /// so the project's Overseer acts on them as on its person's. Set by the
    /// core only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub consent: bool,
    /// With `consent`: how many of its person's asked actions Main had used
    /// by then, this ask included. The project's turn goes on from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<u32>,
    /// With `consent`: the person's line in Main's conversation whose
    /// actions both sides draw on, one budget between them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<u64>,
    /// For an `ask` or `answer`: the manager on the other side, by name
    /// ("the manager of the milestone …"); none when it is Main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    /// For a `brief` line: the morning brief, as data, so a screen can draw
    /// it and open what it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<Box<super::brief::Brief>>,
}
