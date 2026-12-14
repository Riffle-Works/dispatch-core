//! Which servers are on, for a project's runs and for its Overseer, and how
//! a connector is shown. Values in, values out.
//!
//! Until someone chooses, each server is as it was before connectors: a
//! run's agent gets the servers of its own config (Claude Code's user and
//! project servers and enabled plugins' for Claude, Codex's own for Codex,
//! as Codex has it turned on), never the local scope (a run works in a
//! worktree, which never matched it), and the Overseer gets none. A choice
//! applies to every agent that can reach the server.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Serialize;

use super::{Server, Source, Transport};
use crate::model::Adapter;

/// A person's choice for one server in one project; `None` is the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Choice {
    pub runs: Option<bool>,
    pub overseer: Option<bool>,
}

/// Choices by server name.
pub type Choices = BTreeMap<String, Choice>;

/// The agents a run may be: the ones that take MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub const ALL: [Agent; 2] = [Agent::Claude, Agent::Codex];

    /// The agent a run's adapter speaks to; `None` for a one-shot program,
    /// which is given no servers.
    pub fn of(adapter: Adapter) -> Option<Agent> {
        match adapter {
            Adapter::Claude => Some(Agent::Claude),
            Adapter::Codex => Some(Agent::Codex),
            Adapter::OneShot => None,
        }
    }
}

/// Who is getting servers: a project's runs or its Overseer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Who {
    Runs,
    Overseer,
}

/// One connector as `connector.list` shows it: never its environment,
/// headers, arguments or tokens.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub name: String,
    pub source: Source,
    /// The file it is defined in, or the plugin that brings it.
    pub defined_in: String,
    pub transport: Transport,
    /// What it starts (the program, without its arguments) or reaches (the
    /// URL's host).
    pub target: Option<String>,
    /// Who gets it: the project's runs, its Overseer, both or neither.
    pub gets: Vec<Who>,
    /// Which run agents get it: until someone chooses, only the agent whose
    /// config defines it.
    pub run_agents: Vec<Agent>,
    /// Whether a person chose for it here; otherwise it is the default.
    pub chosen: bool,
    /// Whether Dispatch can pass it to an agent at all.
    pub available: bool,
    /// Servers of the same name in other places, which this one hides.
    pub hides: Vec<Source>,
    pub note: Option<String>,
}

/// One server per name, the first of: local, project, user, plugin, Codex,
/// account (Claude Code's own order, then Codex's); with each the sources
/// it hides.
pub fn winners(servers: &[Server]) -> Vec<(&Server, Vec<Source>)> {
    let mut sorted: Vec<&Server> = servers.iter().collect();
    sorted.sort_by_key(|s| s.source);
    let mut out: Vec<(&Server, Vec<Source>)> = Vec::new();
    for s in sorted {
        match out.iter_mut().find(|(w, _)| w.name == s.name) {
            Some((_, hidden)) => hidden.push(s.source),
            None => out.push((s, Vec::new())),
        }
    }
    out
}

/// Whether `agent` can be given the server at all.
pub fn reaches(server: &Server, agent: Agent) -> bool {
    match (server.source, agent) {
        (Source::Account, _) => false,
        // Codex speaks stdio and streamable HTTP only.
        (_, Agent::Codex) => server.transport != Transport::Sse,
        (_, Agent::Claude) => true,
    }
}

/// What runs got before anyone chose.
fn runs_default(server: &Server, agent: Agent) -> bool {
    match server.source {
        Source::Local | Source::Account => false,
        Source::Codex => agent == Agent::Codex && server.raw["enabled"] != false,
        Source::Project | Source::User | Source::Plugin => agent == Agent::Claude,
    }
}

/// Whether `who`, as `agent`, gets the server.
pub fn on(server: &Server, choice: Choice, who: Who, agent: Agent) -> bool {
    if !reaches(server, agent) {
        return false;
    }
    match who {
        Who::Runs => choice.runs.unwrap_or_else(|| runs_default(server, agent)),
        Who::Overseer => choice.overseer.unwrap_or(false),
    }
}

/// The host of a URL, with its port: no scheme, user, path or query.
fn host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    (!host.is_empty()).then(|| host.to_owned())
}

fn target(server: &Server) -> Option<String> {
    match server.transport {
        Transport::Stdio => server.raw["command"].as_str().map(str::to_owned),
        Transport::Http | Transport::Sse => server.raw["url"].as_str().and_then(host),
    }
}

/// Every connector, as shown for a project with `choices`.
pub fn list(servers: &[Server], choices: &Choices) -> Vec<Connector> {
    winners(servers)
        .into_iter()
        .map(|(s, hides)| {
            let choice = choices.get(&s.name).copied().unwrap_or_default();
            let run_agents: Vec<Agent> = Agent::ALL
                .into_iter()
                .filter(|a| on(s, choice, Who::Runs, *a))
                .collect();
            let available = s.source != Source::Account;
            let note = match s.source {
                Source::Account => Some(
                    "Claude Code gets claude.ai connectors from your account, which Dispatch \
                     cannot pass on: add it as a server (`claude mcp add`) to give it to agents"
                        .to_owned(),
                ),
                _ if s.transport == Transport::Sse => {
                    Some("Codex does not take server-sent events: Claude runs only".to_owned())
                }
                _ => None,
            };
            let mut gets = Vec::new();
            if !run_agents.is_empty() {
                gets.push(Who::Runs);
            }
            if available && choice.overseer == Some(true) {
                gets.push(Who::Overseer);
            }
            Connector {
                name: s.name.clone(),
                source: s.source,
                defined_in: s.defined_in.clone(),
                transport: s.transport,
                target: target(s),
                gets,
                run_agents,
                chosen: choice != Choice::default(),
                available,
                hides,
                note,
            }
        })
        .collect()
}

/// The names Codex's own config defines: Codex loads those itself, so a run
/// turns each on or off rather than defining it again.
pub fn codex_names(servers: &[Server]) -> BTreeSet<&str> {
    servers
        .iter()
        .filter(|s| s.source == Source::Codex)
        .map(|s| s.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    pub(crate) fn server(name: &str, source: Source, transport: Transport, raw: Value) -> Server {
        Server {
            name: name.into(),
            source,
            defined_in: "f".into(),
            transport,
            raw,
        }
    }

    fn fixture() -> Vec<Server> {
        vec![
            server(
                "gh",
                Source::User,
                Transport::Stdio,
                json!({ "command": "gh-mcp", "args": ["--token", "s3cret"], "env": { "T": "s3cret" } }),
            ),
            server(
                "db",
                Source::Project,
                Transport::Http,
                json!({ "type": "http", "url": "https://u:p@db.example.com:8443/mcp?key=s3cret", "headers": { "A": "s3cret" } }),
            ),
            server(
                "rail",
                Source::Local,
                Transport::Stdio,
                json!({ "command": "rail" }),
            ),
            server(
                "repl",
                Source::Codex,
                Transport::Stdio,
                json!({ "command": "node", "enabled": false }),
            ),
            server(
                "cx",
                Source::Codex,
                Transport::Http,
                json!({ "url": "https://cx.example.com" }),
            ),
            server(
                "gh",
                Source::Codex,
                Transport::Stdio,
                json!({ "command": "gh-codex" }),
            ),
            server(
                "events",
                Source::User,
                Transport::Sse,
                json!({ "type": "sse", "url": "https://e.example.com" }),
            ),
            server(
                "claude.ai Gmail",
                Source::Account,
                Transport::Http,
                Value::Null,
            ),
        ]
    }

    fn by<'a>(list: &'a [Connector], name: &str) -> &'a Connector {
        list.iter().find(|c| c.name == name).unwrap()
    }

    fn gets(c: &Connector, who: Who) -> bool {
        c.gets.contains(&who)
    }

    #[test]
    fn unchosen_servers_go_where_they_went_before() {
        let list = list(&fixture(), &Choices::new());
        assert_eq!(by(&list, "gh").run_agents, [Agent::Claude]);
        assert_eq!(by(&list, "db").run_agents, [Agent::Claude]);
        assert_eq!(by(&list, "cx").run_agents, [Agent::Codex]);
        assert!(
            !gets(by(&list, "rail"), Who::Runs),
            "a worktree never matched local scope"
        );
        assert!(
            !gets(by(&list, "repl"), Who::Runs),
            "Codex had it turned off"
        );
        assert!(
            list.iter().all(|c| !gets(c, Who::Overseer) && !c.chosen),
            "{list:?}"
        );
        let gmail = by(&list, "claude.ai Gmail");
        assert!(!gmail.available && gmail.gets.is_empty() && gmail.note.is_some());
    }

    #[test]
    fn a_choice_applies_to_every_agent_that_can_reach_it() {
        let mut choices = Choices::new();
        choices.insert(
            "cx".into(),
            Choice {
                runs: Some(true),
                overseer: Some(true),
            },
        );
        choices.insert(
            "gh".into(),
            Choice {
                runs: Some(false),
                overseer: None,
            },
        );
        choices.insert(
            "events".into(),
            Choice {
                runs: Some(true),
                overseer: None,
            },
        );
        choices.insert(
            "claude.ai Gmail".into(),
            Choice {
                runs: Some(true),
                overseer: Some(true),
            },
        );
        let list = list(&fixture(), &choices);
        assert_eq!(by(&list, "cx").run_agents, [Agent::Claude, Agent::Codex]);
        assert_eq!(by(&list, "cx").gets, [Who::Runs, Who::Overseer]);
        assert!(by(&list, "cx").chosen);
        assert!(!gets(by(&list, "gh"), Who::Runs));
        assert_eq!(
            by(&list, "events").run_agents,
            [Agent::Claude],
            "Codex has no SSE"
        );
        let gmail = by(&list, "claude.ai Gmail");
        assert!(
            gmail.gets.is_empty(),
            "an account connector is never passed"
        );
    }

    #[test]
    fn one_server_per_name_in_claude_codes_order_then_codexs() {
        let list = list(&fixture(), &Choices::new());
        let gh: Vec<_> = list.iter().filter(|c| c.name == "gh").collect();
        assert_eq!(gh.len(), 1);
        assert_eq!(gh[0].source, Source::User);
        assert_eq!(gh[0].hides, [Source::Codex]);
    }

    #[test]
    fn a_listing_shows_no_secret() {
        let shown = serde_json::to_string(&list(&fixture(), &Choices::new())).unwrap();
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(!shown.contains("u:p"), "{shown}");
        let list = list(&fixture(), &Choices::new());
        assert_eq!(
            by(&list, "db").target.as_deref(),
            Some("db.example.com:8443")
        );
        assert_eq!(by(&list, "gh").target.as_deref(), Some("gh-mcp"));
    }
}
