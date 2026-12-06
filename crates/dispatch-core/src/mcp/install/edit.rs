//! Putting the Dispatch server into an agent's config text, and taking it
//! out: text in, text out, no files. Every other key and server is kept;
//! TOML keeps its comments and layout. Text that does not parse is refused,
//! never replaced.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// The server's name in every config.
pub const NAME: &str = "dispatch";

/// How a client writes its servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `{"mcpServers": {"dispatch": {...}}}`; `typed` adds `"type": "stdio"`,
    /// as Claude Code writes it.
    Json { typed: bool },
    /// Codex: `[mcp_servers.dispatch]`.
    Toml,
}

/// The server to configure: a program, its arguments and its environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// The Dispatch entry `text` holds, as JSON whatever the format.
pub fn current(format: Format, text: &str) -> Result<Option<Value>, String> {
    match format {
        Format::Json { .. } => {
            let doc = parse_json(text)?;
            Ok(doc.get("mcpServers").and_then(|s| s.get(NAME)).cloned())
        }
        Format::Toml => {
            let doc = parse_toml(text)?;
            Ok(doc
                .get("mcp_servers")
                .and_then(|s| s.get(NAME))
                .map(toml_json))
        }
    }
}

/// `entry` as `format` writes it, as JSON: what `current` reads back.
pub fn wanted(format: Format, entry: &Entry) -> Value {
    let mut out = Map::new();
    if format == (Format::Json { typed: true }) {
        out.insert("type".into(), "stdio".into());
    }
    out.insert("command".into(), entry.command.clone().into());
    out.insert("args".into(), json!(entry.args));
    if !entry.env.is_empty() {
        out.insert("env".into(), json!(entry.env));
    }
    Value::Object(out)
}

/// `text` (`None` when there is no file yet) with the entry set; `None` when
/// it already holds exactly that entry.
pub fn with(format: Format, text: Option<&str>, entry: &Entry) -> Result<Option<String>, String> {
    let text = text.unwrap_or("");
    if current(format, text)?.as_ref() == Some(&wanted(format, entry)) {
        return Ok(None);
    }
    match format {
        Format::Json { .. } => {
            let mut doc = parse_json(text)?;
            servers_json(&mut doc)?.insert(NAME.into(), wanted(format, entry));
            Ok(Some(print_json(&doc)))
        }
        Format::Toml => {
            let mut doc = parse_toml(text)?;
            servers_toml(&mut doc)?.insert(NAME, toml_edit::Item::Table(toml_entry(entry)));
            Ok(Some(doc.to_string()))
        }
    }
}

/// `text` without the entry; `None` when it has none.
pub fn without(format: Format, text: &str) -> Result<Option<String>, String> {
    if current(format, text)?.is_none() {
        return Ok(None);
    }
    match format {
        Format::Json { .. } => {
            let mut doc = parse_json(text)?;
            servers_json(&mut doc)?.remove(NAME);
            Ok(Some(print_json(&doc)))
        }
        Format::Toml => {
            let mut doc = parse_toml(text)?;
            servers_toml(&mut doc)?.remove(NAME);
            Ok(Some(doc.to_string()))
        }
    }
}

fn parse_json(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    if doc.is_object() {
        Ok(doc)
    } else {
        Err("not a JSON object".into())
    }
}

fn print_json(doc: &Value) -> String {
    let mut text = serde_json::to_string_pretty(doc).unwrap_or_default();
    text.push('\n');
    text
}

fn servers_json(doc: &mut Value) -> Result<&mut Map<String, Value>, String> {
    let root = doc.as_object_mut().ok_or("not a JSON object")?;
    root.entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "`mcpServers` is not an object".to_owned())
}

fn parse_toml(text: &str) -> Result<toml_edit::DocumentMut, String> {
    text.parse()
        .map_err(|e| format!("not valid TOML: {e}").trim_end().to_owned())
}

fn servers_toml(doc: &mut toml_edit::DocumentMut) -> Result<&mut dyn toml_edit::TableLike, String> {
    if !doc.contains_key("mcp_servers") {
        let mut table = toml_edit::Table::new();
        // No bare `[mcp_servers]` header: only `[mcp_servers.dispatch]`.
        table.set_implicit(true);
        doc.insert("mcp_servers", toml_edit::Item::Table(table));
    }
    doc["mcp_servers"]
        .as_table_like_mut()
        .ok_or_else(|| "`mcp_servers` is not a table".to_owned())
}

fn toml_entry(entry: &Entry) -> toml_edit::Table {
    let mut table = toml_edit::Table::new();
    table.insert("command", toml_edit::value(entry.command.as_str()));
    let args: toml_edit::Array = entry.args.iter().map(String::as_str).collect();
    table.insert("args", toml_edit::value(args));
    if !entry.env.is_empty() {
        let mut env = toml_edit::InlineTable::new();
        for (k, v) in &entry.env {
            env.insert(k, v.as_str().into());
        }
        table.insert("env", toml_edit::value(env));
    }
    table
}

/// A TOML item as JSON, enough to compare entries.
fn toml_json(item: &toml_edit::Item) -> Value {
    if let Some(table) = item.as_table_like() {
        return table
            .iter()
            .map(|(k, v)| (k.to_owned(), toml_json(v)))
            .collect::<Map<_, _>>()
            .into();
    }
    match item.as_value() {
        Some(toml_edit::Value::String(s)) => s.value().clone().into(),
        Some(toml_edit::Value::Integer(i)) => (*i.value()).into(),
        Some(toml_edit::Value::Boolean(b)) => (*b.value()).into(),
        Some(toml_edit::Value::Array(a)) => a
            .iter()
            .map(|v| toml_json(&toml_edit::Item::Value(v.clone())))
            .collect(),
        Some(toml_edit::Value::InlineTable(t)) => t
            .iter()
            .map(|(k, v)| (k.to_owned(), toml_json(&toml_edit::Item::Value(v.clone()))))
            .collect::<Map<_, _>>()
            .into(),
        Some(other) => other.to_string().trim().into(),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: Format = Format::Json { typed: false };

    fn entry() -> Entry {
        Entry {
            command: "/bin/dispatch-core".into(),
            args: vec!["mcp".into()],
            env: [("DISPATCH_SESSION".to_owned(), "work".to_owned())].into(),
        }
    }

    #[test]
    fn json_keeps_other_keys_and_servers() {
        let text = r#"{"a":1,"mcpServers":{"other":{"command":"x"}}}"#;
        let out = with(JSON, Some(text), &entry()).unwrap().unwrap();
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["a"], 1);
        assert_eq!(doc["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            doc["mcpServers"]["dispatch"]["env"]["DISPATCH_SESSION"],
            "work"
        );
        assert_eq!(with(JSON, Some(&out), &entry()).unwrap(), None);
    }

    #[test]
    fn a_missing_file_gets_just_the_server() {
        let out = with(Format::Json { typed: true }, None, &entry())
            .unwrap()
            .unwrap();
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["mcpServers"]["dispatch"]["type"], "stdio");
    }

    #[test]
    fn a_changed_command_is_rewritten() {
        let out = with(JSON, None, &entry()).unwrap().unwrap();
        let moved = Entry {
            command: "/new/dispatch-core".into(),
            ..entry()
        };
        let again = with(JSON, Some(&out), &moved).unwrap().unwrap();
        assert!(again.contains("/new/dispatch-core"));
    }

    #[test]
    fn json_that_is_not_an_object_is_refused() {
        assert!(with(JSON, Some("[]"), &entry()).is_err());
        assert!(with(JSON, Some(r#"{"mcpServers":3}"#), &entry()).is_err());
        assert!(with(JSON, Some("{"), &entry()).is_err());
    }

    #[test]
    fn toml_keeps_comments_and_reads_back_the_same() {
        let text = "# mine\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        let out = with(Format::Toml, Some(text), &entry()).unwrap().unwrap();
        assert!(out.starts_with(text), "{out}");
        assert!(out.contains("[mcp_servers.dispatch]"), "{out}");
        assert!(!out.contains("[mcp_servers]\n"), "{out}");
        assert_eq!(with(Format::Toml, Some(&out), &entry()).unwrap(), None);
        let back = without(Format::Toml, &out).unwrap().unwrap();
        assert_eq!(back.trim_end(), text.trim_end());
    }

    #[test]
    fn removing_what_is_not_there_changes_nothing() {
        assert_eq!(without(JSON, "{}").unwrap(), None);
        assert_eq!(without(Format::Toml, "").unwrap(), None);
    }
}
