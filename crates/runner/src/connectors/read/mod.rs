//! Reading each config file's text into [`Server`]s: no files, no home.
//! A file that does not parse is an `Err` saying why, for the list to
//! report; a server that is not an object, or names no way to reach it, is
//! skipped.

use serde_json::{Map, Value};

use super::{DISPATCH, Server, Source, Transport};

/// What `${CLAUDE_PLUGIN_ROOT}` stands for in a plugin's server.
const PLUGIN_ROOT: &str = "${CLAUDE_PLUGIN_ROOT}";

/// How a Claude Code server is reached: its `type`, or without one, a
/// `command` (stdio) or a `url` (HTTP).
pub fn claude_transport(raw: &Value) -> Option<Transport> {
    match raw["type"].as_str() {
        Some("stdio") => Some(Transport::Stdio),
        Some("http") => Some(Transport::Http),
        Some("sse") => Some(Transport::Sse),
        None if raw["command"].is_string() => Some(Transport::Stdio),
        None if raw["url"].is_string() => Some(Transport::Http),
        // An unknown `type`, or nothing to reach.
        _ => None,
    }
}

/// How a Codex server is reached: a `command`, or a `url`.
pub fn codex_transport(raw: &Value) -> Option<Transport> {
    if raw["command"].is_string() {
        Some(Transport::Stdio)
    } else if raw["url"].is_string() {
        Some(Transport::Http)
    } else {
        None
    }
}

fn parse_json(text: &str, what: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|err| format!("{what} is not JSON: {err}"))
}

/// The servers in one `mcpServers`-shaped map, as Claude Code defines them.
fn claude_servers(
    map: Option<&Map<String, Value>>,
    source: Source,
    defined_in: &str,
    name_of: impl Fn(&str) -> String,
) -> Vec<Server> {
    map.into_iter()
        .flatten()
        .filter(|(name, _)| name.as_str() != DISPATCH)
        .filter_map(|(name, raw)| {
            let transport = claude_transport(raw).filter(|_| raw.is_object())?;
            Some(Server {
                name: name_of(name),
                source,
                defined_in: defined_in.to_owned(),
                transport,
                raw: raw.clone(),
            })
        })
        .collect()
}

/// `~/.claude.json`: the user's servers, this project's local ones (keyed
/// by the project's folder), and the claude.ai account connectors it has
/// seen connected.
pub fn claude_json(text: &str, project: &str, defined_in: &str) -> Result<Vec<Server>, String> {
    let doc = parse_json(text, defined_in)?;
    let mut out = claude_servers(
        doc["projects"][project]["mcpServers"].as_object(),
        Source::Local,
        defined_in,
        str::to_owned,
    );
    out.extend(claude_servers(
        doc["mcpServers"].as_object(),
        Source::User,
        defined_in,
        str::to_owned,
    ));
    out.extend(
        doc["claudeAiMcpEverConnected"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|name| Server {
                name: name.to_owned(),
                source: Source::Account,
                defined_in: "your claude.ai account".into(),
                transport: Transport::Http,
                raw: Value::Null,
            }),
    );
    Ok(out)
}

/// The servers of a `.mcp.json`: under `mcpServers`, or (as some plugins
/// write it) at the top level.
fn mcp_map(doc: &Value) -> Option<&Map<String, Value>> {
    doc.get("mcpServers")
        .and_then(Value::as_object)
        .or_else(|| doc.as_object())
}

/// A project's `.mcp.json`.
pub fn mcp_json(text: &str, defined_in: &str) -> Result<Vec<Server>, String> {
    let doc = parse_json(text, defined_in)?;
    Ok(claude_servers(
        mcp_map(&doc),
        Source::Project,
        defined_in,
        str::to_owned,
    ))
}

/// The plugins Claude Code's settings turn on, `name@marketplace`: each
/// settings file in order, a later one overriding an earlier one.
pub fn enabled_plugins(settings: &[&str]) -> Vec<String> {
    let mut on = Map::new();
    for text in settings {
        if let Ok(doc) = serde_json::from_str::<Value>(text)
            && let Some(map) = doc["enabledPlugins"].as_object()
        {
            on.extend(map.clone());
        }
    }
    on.into_iter()
        .filter(|(_, v)| *v == Value::Bool(true))
        .map(|(k, _)| k)
        .collect()
}

/// Where an installed plugin lives, from `installed_plugins.json`: the
/// install for this project if there is one, else the user's.
pub fn install_path(text: &str, plugin: &str, project: &str) -> Option<String> {
    let doc: Value = serde_json::from_str(text).ok()?;
    let installs = doc["plugins"][plugin].as_array()?;
    let path = |i: &Value| i["installPath"].as_str().map(str::to_owned);
    installs
        .iter()
        .find(|i| i["projectPath"] == project)
        .or_else(|| installs.iter().find(|i| i["scope"] == "user"))
        .or_else(|| installs.first())
        .and_then(path)
}

/// Where a plugin's manifest (`.claude-plugin/plugin.json`) puts its
/// servers, besides its `.mcp.json`.
#[derive(Debug, Clone, PartialEq)]
pub enum ManifestServers {
    /// Written in the manifest itself.
    Inline(Value),
    /// In this file, relative to the plugin's folder.
    File(String),
}

pub fn manifest_servers(text: &str) -> Option<ManifestServers> {
    let doc: Value = serde_json::from_str(text).ok()?;
    match &doc["mcpServers"] {
        Value::Object(_) => Some(ManifestServers::Inline(
            serde_json::json!({ "mcpServers": doc["mcpServers"] }),
        )),
        Value::String(path) => Some(ManifestServers::File(path.clone())),
        _ => None,
    }
}

/// Put the plugin's folder where its config says `${CLAUDE_PLUGIN_ROOT}`,
/// as Claude Code does when it starts the plugin's servers itself.
fn with_root(raw: &Value, root: &str) -> Value {
    match raw {
        Value::String(s) => Value::String(s.replace(PLUGIN_ROOT, root)),
        Value::Array(items) => Value::Array(items.iter().map(|v| with_root(v, root)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), with_root(v, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One `.mcp.json`-shaped document of plugin `plugin` (`name@marketplace`),
/// installed at `root`. Each server is named as Claude Code names it,
/// `plugin:<name>:<server>`.
pub fn plugin_servers(plugin: &str, root: &str, text: &str) -> Result<Vec<Server>, String> {
    let short = plugin.split('@').next().unwrap_or(plugin);
    let doc = with_root(&parse_json(text, &format!("plugin {plugin}"))?, root);
    Ok(claude_servers(
        mcp_map(&doc),
        Source::Plugin,
        &format!("plugin {plugin}"),
        |name| format!("plugin:{short}:{name}"),
    ))
}

/// A TOML value as JSON: what a Codex server's definition is kept as.
fn toml_to_json(v: &toml_edit::Value) -> Value {
    use toml_edit::Value as T;
    match v {
        T::String(s) => Value::String(s.value().clone()),
        T::Integer(i) => Value::from(*i.value()),
        T::Float(f) => Value::from(*f.value()),
        T::Boolean(b) => Value::Bool(*b.value()),
        T::Datetime(d) => Value::String(d.value().to_string()),
        T::Array(a) => Value::Array(a.iter().map(toml_to_json).collect()),
        T::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_owned(), toml_to_json(v)))
                .collect(),
        ),
    }
}

fn item_to_json(item: &toml_edit::Item) -> Value {
    match item {
        toml_edit::Item::Value(v) => toml_to_json(v),
        toml_edit::Item::Table(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_owned(), item_to_json(v)))
                .collect(),
        ),
        toml_edit::Item::ArrayOfTables(a) => Value::Array(
            a.iter()
                .map(|t| item_to_json(&toml_edit::Item::Table(t.clone())))
                .collect(),
        ),
        toml_edit::Item::None => Value::Null,
    }
}

/// Codex's `config.toml`: its `[mcp_servers.<name>]` tables.
pub fn codex_toml(text: &str, defined_in: &str) -> Result<Vec<Server>, String> {
    let doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|err| format!("{defined_in} is not TOML: {err}"))?;
    let servers = doc.get("mcp_servers").map(item_to_json);
    Ok(servers
        .as_ref()
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(name, _)| name.as_str() != DISPATCH)
        .filter_map(|(name, raw)| {
            let transport = codex_transport(raw)?;
            Some(Server {
                name: name.clone(),
                source: Source::Codex,
                defined_in: defined_in.to_owned(),
                transport,
                raw: raw.clone(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests;
