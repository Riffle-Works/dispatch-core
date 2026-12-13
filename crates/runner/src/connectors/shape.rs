//! The servers an agent gets, in its own config's shape: Claude Code's
//! `--mcp-config` entries, or Codex's `mcp_servers` tables. Values in,
//! values out.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::choose::{Agent, Choices, Who, codex_names, on, winners};
use super::{Server, Source, Transport};

/// Copy the listed keys of `from` that are set into `to`.
fn copy(from: &Value, to: &mut Map<String, Value>, keys: &[(&str, &str)]) {
    for (src, dst) in keys {
        if let Some(v) = from.get(*src).filter(|v| !v.is_null()) {
            to.insert((*dst).to_owned(), v.clone());
        }
    }
}

/// A server as Claude Code's `--mcp-config` takes it.
pub fn for_claude(server: &Server) -> Option<Value> {
    if server.source == Source::Account {
        return None;
    }
    if !server.source.is_codex() {
        return Some(server.raw.clone());
    }
    let raw = &server.raw;
    let mut out = Map::new();
    match server.transport {
        Transport::Stdio => {
            out.insert("type".into(), json!("stdio"));
            copy(
                raw,
                &mut out,
                &[
                    ("command", "command"),
                    ("args", "args"),
                    ("env", "env"),
                    ("cwd", "cwd"),
                ],
            );
        }
        Transport::Http | Transport::Sse => {
            out.insert("type".into(), json!("http"));
            copy(raw, &mut out, &[("url", "url")]);
            // Claude Code fills `${VAR}` from its environment, as Codex
            // does for the headers it names by variable.
            let mut headers = raw["http_headers"].as_object().cloned().unwrap_or_default();
            for (name, var) in raw["env_http_headers"].as_object().into_iter().flatten() {
                if let Some(var) = var.as_str() {
                    headers.insert(name.clone(), json!(format!("${{{var}}}")));
                }
            }
            if let Some(var) = raw["bearer_token_env_var"].as_str() {
                headers.insert("Authorization".into(), json!(format!("Bearer ${{{var}}}")));
            }
            if !headers.is_empty() {
                out.insert("headers".into(), Value::Object(headers));
            }
        }
    }
    Some(Value::Object(out))
}

/// A server as Codex's `mcp_servers` takes it; `None` for one Codex
/// cannot reach.
pub fn for_codex(server: &Server) -> Option<Value> {
    if server.source.is_codex() {
        return Some(server.raw.clone());
    }
    let raw = &server.raw;
    let mut out = Map::new();
    match server.transport {
        Transport::Stdio => {
            copy(
                raw,
                &mut out,
                &[
                    ("command", "command"),
                    ("args", "args"),
                    ("env", "env"),
                    ("cwd", "cwd"),
                ],
            );
        }
        Transport::Http => copy(
            raw,
            &mut out,
            &[("url", "url"), ("headers", "http_headers")],
        ),
        Transport::Sse => return None,
    }
    Some(Value::Object(out))
}

/// What `who`, as `agent`, gets besides Dispatch's own server, by name, in
/// that agent's shape. For Codex, every server its own config defines is
/// named, `enabled` or not, so it loads exactly these.
pub fn grant(
    servers: &[Server],
    choices: &Choices,
    who: Who,
    agent: Agent,
) -> BTreeMap<String, Value> {
    let codex_own = codex_names(servers);
    let mut out = BTreeMap::new();
    for (server, _) in winners(servers) {
        let choice = choices.get(&server.name).copied().unwrap_or_default();
        let is_on = on(server, choice, who, agent);
        let entry = match agent {
            Agent::Codex if codex_own.contains(server.name.as_str()) => {
                Some(json!({ "enabled": is_on }))
            }
            _ if !is_on => None,
            Agent::Claude => for_claude(server),
            Agent::Codex => for_codex(server),
        };
        if let Some(entry) = entry {
            out.insert(server.name.clone(), entry);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::choose::Choice;
    use super::*;

    fn server(name: &str, source: Source, transport: Transport, raw: Value) -> Server {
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
                json!({ "command": "gh-mcp", "env": { "T": "t" } }),
            ),
            server(
                "rail",
                Source::Local,
                Transport::Stdio,
                json!({ "command": "rail" }),
            ),
            server(
                "plugin:ctx:ctx",
                Source::Plugin,
                Transport::Http,
                json!({ "type": "http", "url": "https://ctx", "headers": { "K": "k" } }),
            ),
            server(
                "repl",
                Source::Codex,
                Transport::Stdio,
                json!({ "command": "node", "env": { "S": "s" } }),
            ),
            server(
                "ph",
                Source::Codex,
                Transport::Http,
                json!({ "url": "https://ph", "bearer_token_env_var": "PH_KEY", "http_headers": { "X": "1" } }),
            ),
            server(
                "events",
                Source::User,
                Transport::Sse,
                json!({ "type": "sse", "url": "https://e" }),
            ),
            server(
                "claude.ai Gmail",
                Source::Account,
                Transport::Http,
                Value::Null,
            ),
        ]
    }

    #[test]
    fn a_claude_run_gets_what_it_got_before_until_someone_chooses() {
        let got = grant(&fixture(), &Choices::new(), Who::Runs, Agent::Claude);
        let names: Vec<&str> = got.keys().map(String::as_str).collect();
        assert_eq!(names, ["events", "gh", "plugin:ctx:ctx"]);
        assert_eq!(
            got["gh"]["env"]["T"], "t",
            "the agent gets the whole definition"
        );
    }

    #[test]
    fn a_codex_run_names_each_of_its_own_servers_on_or_off() {
        let mut choices = Choices::new();
        choices.insert(
            "repl".into(),
            Choice {
                runs: Some(false),
                overseer: None,
            },
        );
        choices.insert(
            "gh".into(),
            Choice {
                runs: Some(true),
                overseer: None,
            },
        );
        let got = grant(&fixture(), &choices, Who::Runs, Agent::Codex);
        assert_eq!(got["repl"], json!({ "enabled": false }));
        assert_eq!(got["ph"], json!({ "enabled": true }));
        assert_eq!(
            got["gh"],
            json!({ "command": "gh-mcp", "env": { "T": "t" } })
        );
        assert!(
            !got.contains_key("plugin:ctx:ctx") && !got.contains_key("events"),
            "{got:?}"
        );
    }

    #[test]
    fn the_overseer_gets_only_what_was_turned_on_for_it() {
        assert!(grant(&fixture(), &Choices::new(), Who::Overseer, Agent::Claude).is_empty());
        let mut choices = Choices::new();
        choices.insert(
            "ph".into(),
            Choice {
                runs: None,
                overseer: Some(true),
            },
        );
        choices.insert(
            "claude.ai Gmail".into(),
            Choice {
                runs: None,
                overseer: Some(true),
            },
        );
        let got = grant(&fixture(), &choices, Who::Overseer, Agent::Claude);
        assert_eq!(got.keys().collect::<Vec<_>>(), ["ph"]);
        assert_eq!(
            got["ph"],
            json!({ "type": "http", "url": "https://ph",
                    "headers": { "X": "1", "Authorization": "Bearer ${PH_KEY}" } })
        );
    }

    #[test]
    fn claude_servers_are_reshaped_for_codex() {
        let http = server(
            "x",
            Source::Project,
            Transport::Http,
            json!({ "type": "http", "url": "https://x", "headers": { "A": "a" } }),
        );
        assert_eq!(
            for_codex(&http),
            Some(json!({ "url": "https://x", "http_headers": { "A": "a" } }))
        );
        let sse = server(
            "e",
            Source::User,
            Transport::Sse,
            json!({ "type": "sse", "url": "https://e" }),
        );
        assert_eq!(for_codex(&sse), None);
        let stdio = server(
            "repl",
            Source::Codex,
            Transport::Stdio,
            json!({ "command": "node", "args": ["r"], "enabled": true }),
        );
        assert_eq!(
            for_claude(&stdio),
            Some(json!({ "type": "stdio", "command": "node", "args": ["r"] }))
        );
    }
}
