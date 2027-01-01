//! `connector.list` and `connector.set`, and what a run's or the Overseer's
//! host is given from them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::choose::{self, Agent, Choice, Choices, Connector, Who};
use super::disk::{self, Found, Places};
use super::{shape, store};
use crate::model::Run;
use crate::runtime::Runner;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// The project: its id, name or folder.
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ConnectorList {
    /// The project's id.
    project: String,
    connectors: Vec<Connector>,
    /// Config files that could not be read: their servers are missing.
    problems: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// The project: its id, name or folder.
    project: String,
    /// The server's name, as `connector list` shows it.
    name: String,
    /// Whether the project's runs get it. Left out, it stays as it is.
    runs: Option<bool>,
    /// Whether the project's Overseer gets it. Left out, it stays as it is.
    overseer: Option<bool>,
}

/// The project a param names: its id and folder.
fn project(runner: &Runner, kernel: &Kernel, key: &str) -> Result<(String, String), RpcError> {
    // A folder is matched as registered: absolute, links resolved.
    let key = terminals::platform::canonical(key)
        .map_or_else(|_| key.to_owned(), |p| p.to_string_lossy().into_owned());
    let p = crate::start::project(runner, kernel, &key)?;
    Ok((p.id, p.path))
}

/// What the config files hold for a project's folder.
fn found(project: &Path) -> Found {
    match Places::from_env() {
        Some(places) => disk::find(&places, project),
        None => Found {
            servers: Vec::new(),
            problems: vec!["no home folder, so no agent config was read".into()],
        },
    }
}

fn list(runner: &Runner, kernel: &Kernel, p: &ListParams) -> Result<ConnectorList, RpcError> {
    let (id, path) = project(runner, kernel, &p.project)?;
    let choices = kernel.read(|c| store::choices(c, &id))?;
    let found = found(Path::new(&path));
    Ok(ConnectorList {
        project: id,
        connectors: choose::list(&found.servers, &choices),
        problems: found.problems,
    })
}

fn set(runner: &Runner, kernel: &Kernel, p: &SetParams) -> Result<Connector, RpcError> {
    if p.runs.is_none() && p.overseer.is_none() {
        return Err(RpcError::invalid_params("say `runs`, `overseer` or both")
            .hint("`dispatch-core connector set <name> --runs false`"));
    }
    let (id, path) = project(runner, kernel, &p.project)?;
    let found = found(Path::new(&path));
    let Some(shown) = choose::list(&found.servers, &Choices::new())
        .into_iter()
        .find(|c| c.name == p.name)
    else {
        return Err(
            RpcError::not_found(format!("no MCP server `{}` for this project", p.name))
                .hint("`dispatch-core connector list` shows them."),
        );
    };
    if !shown.available {
        return Err(RpcError::invalid_params(format!(
            "Dispatch cannot pass `{}` to an agent",
            p.name
        ))
        .hint(shown.note.unwrap_or_default()));
    }
    let choice = Choice {
        runs: p.runs,
        overseer: p.overseer,
    };
    let choices = kernel.write(|w| {
        store::set(w.conn(), &id, &p.name, choice, kernel::now_ms())?;
        store::choices(w.conn(), &id)
    })?;
    choose::list(&found.servers, &choices)
        .into_iter()
        .find(|c| c.name == p.name)
        .ok_or_else(|| RpcError::internal("the server went missing"))
}

/// What a run's agent gets besides Dispatch's own server, in its shape; and
/// config files that could not be read.
pub fn grant_for_run(
    runner: &Runner,
    kernel: &Kernel,
    run: &Run,
) -> Result<(BTreeMap<String, Value>, Vec<String>), RpcError> {
    let Some(agent) = Agent::of(run.adapter) else {
        return Ok((BTreeMap::new(), Vec::new()));
    };
    let (id, path) = project(runner, kernel, &run.project)?;
    let choices = kernel.read(|c| store::choices(c, &id))?;
    let found = found(Path::new(&path));
    Ok((
        shape::grant(&found.servers, &choices, Who::Runs, agent),
        found.problems,
    ))
}

/// What the Overseer's agent gets besides Dispatch's own server, from the
/// choices of each project it serves (folder and choices): a server one
/// project turns on is on.
pub fn grant_for_overseer(
    projects: &[(String, Choices)],
    agent: Option<Agent>,
) -> BTreeMap<String, Value> {
    let Some(agent) = agent else {
        return BTreeMap::new();
    };
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    for (path, choices) in projects {
        if !choices.values().any(|c| c.overseer == Some(true)) {
            continue;
        }
        let found = found(Path::new(path));
        for (name, entry) in shape::grant(&found.servers, choices, Who::Overseer, agent) {
            let off = |v: &Value| *v == serde_json::json!({ "enabled": false });
            match out.get(&name) {
                Some(had) if !off(had) => {}
                _ => {
                    out.insert(name, entry);
                }
            }
        }
    }
    out
}

fn render_list(v: &Value) -> String {
    let mut lines = Vec::new();
    for c in v["connectors"].as_array().into_iter().flatten() {
        let flag = |on: bool| if on { "on " } else { "off" };
        let state = if c["available"] == true {
            let gets = |who: &str| {
                c["gets"]
                    .as_array()
                    .is_some_and(|g| g.iter().any(|w| w == who))
            };
            format!(
                "runs {}  overseer {}",
                flag(gets("runs")),
                flag(gets("overseer"))
            )
        } else {
            "not passable".to_owned()
        };
        lines.push(format!(
            "{:<28} {:<26} {}  ({}, {})",
            c["name"].as_str().unwrap_or("?"),
            state,
            c["transport"].as_str().unwrap_or("?"),
            c["source"].as_str().unwrap_or("?"),
            c["definedIn"].as_str().unwrap_or("?"),
        ));
    }
    if lines.is_empty() {
        lines.push("No MCP servers in Claude Code's or Codex's config.".into());
    }
    for p in v["problems"].as_array().into_iter().flatten() {
        lines.push(format!("! {}", p.as_str().unwrap_or("?")));
    }
    lines.join("\n")
}

pub fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    table.add_migrations(store::MIGRATIONS);
    let r = runner.clone();
    table.add(
        method(
            "connector.list",
            "Every MCP server an agent on the project could get, and whether its runs \
             and its Overseer do.\n\n\
             Read from Claude Code's config (`~/.claude.json`, the project's `.mcp.json`, \
             enabled plugins) and Codex's (`~/.codex/config.toml`). Never shows a \
             server's environment, headers, arguments or tokens. Agents get Dispatch's \
             own server and exactly the ones on: `gets` names who (`runs`, `overseer`).",
            move |ctx, p: ListParams| list(&r, ctx.kernel, &p),
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(render_list),
    );
    let r = runner.clone();
    table.add(
        method(
            "connector.set",
            "Turn an MCP server on or off for the project's runs, its Overseer, or both.\n\n\
             Until set, runs get what they always did (each agent its own config's \
             servers) and the Overseer gets none. The next run or Overseer turn gets the \
             change.",
            move |ctx, p: SetParams| set(&r, ctx.kernel, &p),
        )
        .positional(&["name"])
        .cli_fills(&["project"]),
    );
}
