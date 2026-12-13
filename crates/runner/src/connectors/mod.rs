//! Connectors: the MCP servers an agent here could get, read from Claude
//! Code's and Codex's own config, and the per-project choice of which ones
//! a project's runs and its Overseer get. An agent gets Dispatch's own
//! server and exactly the ones on, so what `connector.list` shows is what
//! the agent gets.
//!
//! `read` parses each config file's text, `choose` decides what is on and
//! how it is shown, `shape` puts it in each agent's own shape (those three
//! take values and return values), `disk` finds and reads the files,
//! `store` keeps the choices, `api` declares the methods.

mod api;
pub mod choose;
pub mod disk;
pub mod read;
pub mod shape;
pub mod store;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use api::{grant_for_overseer, grant_for_run, register};

/// The name Dispatch's own server has in every agent. A server of the
/// person's under this name is never listed or passed: it would replace it.
pub const DISPATCH: &str = "dispatch";

/// Where a server is defined.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// Claude Code's local scope: `~/.claude.json` under this project's
    /// folder. Runs never had these: a run works in a worktree.
    Local,
    /// The project's `.mcp.json`.
    Project,
    /// Claude Code's user scope: `~/.claude.json` `mcpServers`.
    User,
    /// An enabled Claude Code plugin's own servers.
    Plugin,
    /// Codex's `~/.codex/config.toml` `[mcp_servers]`.
    Codex,
    /// A claude.ai account connector. Claude Code fetches these from the
    /// account, not from a file, so Dispatch cannot pass one to an agent.
    Account,
}

impl Source {
    /// Which agent's config it comes from: Codex's, or Claude Code's.
    pub fn is_codex(self) -> bool {
        self == Source::Codex
    }
}

/// How the agent reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Transport {
    /// A program the agent starts.
    Stdio,
    /// Streamable HTTP.
    Http,
    /// Server-sent events (Claude Code only).
    Sse,
}

/// One server as its config defines it, secrets and all. Never returned by
/// a method: [`choose::Connector`] is what is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    /// As the agent names it: a plugin's `plugin:<plugin>:<server>`.
    pub name: String,
    pub source: Source,
    /// The file it is in, or the plugin that brings it.
    pub defined_in: String,
    pub transport: Transport,
    /// Its definition, in the shape of the config it came from (Claude
    /// Code's JSON, or Codex's TOML as JSON).
    pub raw: Value,
}
