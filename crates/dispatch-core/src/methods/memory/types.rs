//! The memory methods' params, results and events.

use memory::decay::Decay;
use memory::rules::{Outcome, Proposal};
use memory::{Entry, Kind, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An entry as the API shows it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    /// The project whose line holds it; none for a personal entry kept for
    /// every project.
    pub project: Option<String>,
    pub entry: Entry,
    /// Fresh, stale (left out of prompts) or expired, from its last use.
    pub decay: Decay,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProposalView {
    pub project: String,
    pub proposal: Proposal,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EntryList {
    pub entries: Vec<EntryView>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProposalList {
    pub proposals: Vec<ProposalView>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Saved {
    pub outcome: Outcome,
    pub entry: Option<EntryView>,
    /// The proposal waiting for a person.
    pub proposal: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Prompt {
    /// The `## Memory` section, or null when nothing reaches the task.
    pub text: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Moved {
    /// Files written or entries made.
    pub count: usize,
    /// Files left alone because nothing in them changed.
    pub unchanged: usize,
    pub dir: String,
}

// ---- params ----

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SaveParams {
    /// Its id, name or folder. The operator may leave it out, and so may the
    /// Overseer, for personal entries kept for every project (a project's
    /// Overseer then has its own project); everyone else names it.
    pub project: Option<String>,
    /// `team` (the default) travels with the project; `personal` stays on
    /// this machine.
    pub scope: Option<Scope>,
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Team entries: the milestone (or task) it applies under.
    pub milestone: Option<String>,
    /// Team entries: the tasks it applies to.
    #[serde(default)]
    pub applies_to: Vec<String>,
    /// Personal entries: only for this project.
    #[serde(default)]
    pub project_only: bool,
    /// Keep it at the top of every prompt it reaches. A person's choice.
    #[serde(default)]
    pub pinned: bool,
    /// The entry this one replaces: its id or `#handle`.
    pub supersedes: Option<String>,
    /// When acting for a run (`run:<id>`) or agent (`agent:<name>`).
    pub author: Option<String>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GetParams {
    /// Its id, name or folder. The operator may leave it out, and so may the
    /// Overseer, for personal entries kept for every project (a project's
    /// Overseer then has its own project); everyone else names it.
    pub project: Option<String>,
    /// Its id or `#handle`.
    pub entry: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SearchParams {
    /// Its id, name or folder. The operator may leave it out, and so may the
    /// Overseer, for personal entries kept for every project (a project's
    /// Overseer then has its own project); everyone else names it.
    pub project: Option<String>,
    pub query: String,
    pub scope: Option<Scope>,
    pub kind: Option<Kind>,
    /// Include stale entries, left out of prompts.
    #[serde(default)]
    pub include_stale: bool,
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ListParams {
    /// Its id, name or folder. The operator may leave it out, and so may the
    /// Overseer, for personal entries kept for every project (a project's
    /// Overseer then has its own project); everyone else names it.
    pub project: Option<String>,
    pub scope: Option<Scope>,
    /// Include retired and expired entries.
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ForgetParams {
    pub project: String,
    pub entry: String,
    pub reason: String,
    pub author: Option<String>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProjectParams {
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DecideParams {
    pub project: String,
    pub proposal: String,
    pub approve: bool,
    pub reason: Option<String>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PromptParams {
    pub project: String,
    pub task: String,
    /// The agent has the memory tools (the default).
    pub tools: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DirParams {
    pub project: String,
    /// The agent's memory folder, such as Claude Code's
    /// `~/.claude/projects/<project>/memory`.
    pub dir: String,
    /// When acting for an agent (`agent:<name>`), for an import.
    pub author: Option<String>,
}

// ---- events ----

#[derive(Debug, Serialize, JsonSchema)]
pub struct MemoryChangedEvent {
    /// None for a personal entry kept for every project.
    pub project: Option<String>,
    pub entry: Entry,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProposalEvent {
    pub project: String,
    pub proposal: Proposal,
}
