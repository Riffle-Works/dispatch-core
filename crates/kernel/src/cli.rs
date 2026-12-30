//! CLI commands, generated from the method table.
//!
//! A method `project.add` is the command `project add`. Each param is a
//! `--flag` named after it in kebab case, or a positional word when the
//! declaration says so. One command is always exactly one call.

use std::fmt::Write as _;

use serde_json::{Map, Value};

use crate::methods::{MethodDef, MethodTable};
use crate::rpc::RpcError;
use crate::schema::{properties, required_names};

/// Find the method whose command words begin `words`. Returns it and how
/// many words it used.
pub fn find<'t, S: AsRef<str>>(
    table: &'t MethodTable,
    words: &[S],
) -> Option<(&'t MethodDef, usize)> {
    table
        .methods()
        .filter(|def| {
            let cmd = def.command_words();
            cmd.len() <= words.len() && cmd.iter().zip(words).all(|(a, b)| *a == b.as_ref())
        })
        .max_by_key(|def| def.command_words().len())
        .map(|def| (def, def.command_words().len()))
}

/// `waitingOn` → `waiting-on`.
pub fn flag_name(param: &str) -> String {
    let mut out = String::with_capacity(param.len() + 2);
    for c in param.chars() {
        if c == '_' {
            out.push('-');
        } else if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The JSON types a schema accepts, ignoring `null`, each once. An enum
/// written as `oneOf`/`anyOf` branches (each a `const`) has its branches'
/// types.
fn types(schema: &Value) -> Vec<&str> {
    let mut out: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
        _ => ["anyOf", "oneOf"]
            .iter()
            .filter_map(|k| schema[*k].as_array())
            .flatten()
            .flat_map(types)
            .collect(),
    };
    out.retain(|t| *t != "null");
    out.dedup();
    out
}

/// Whether a schema allows only a closed set of values or ones that never
/// hold a comma (an enum, numbers, booleans), so a comma can separate items
/// of an array of them. Free text never splits.
fn splits_on_commas(item: &Value) -> bool {
    closed(item) || matches!(types(item).as_slice(), ["integer" | "number" | "boolean"])
}

/// Whether a schema allows only a closed set of values: an `enum`, or
/// `oneOf`/`anyOf` branches that are each a `const`.
fn closed(schema: &Value) -> bool {
    schema["enum"].is_array()
        || ["anyOf", "oneOf"].iter().any(|k| {
            schema[*k]
                .as_array()
                .is_some_and(|b| !b.is_empty() && b.iter().all(|b| !b["const"].is_null()))
        })
}

fn is_flag(schema: &Value) -> bool {
    types(schema) == ["boolean"]
}

/// Turn one CLI word into the JSON value a param's schema expects.
fn parse_value(param: &str, schema: &Value, raw: &str) -> Result<Value, RpcError> {
    let bad = |what: &str| {
        RpcError::invalid_params(format!(
            "--{} expects {what}, got `{raw}`",
            flag_name(param)
        ))
    };
    match types(schema).as_slice() {
        // A closed set's value may also come JSON-quoted (`'"manual"'`), as
        // scripts wrote it before enums were read as strings; free text is
        // always taken as written.
        ["string"] if closed(schema) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::String(word)) => Ok(Value::String(word)),
            _ => Ok(Value::String(raw.to_owned())),
        },
        ["string"] => Ok(Value::String(raw.to_owned())),
        ["integer"] => raw
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| bad("a whole number")),
        ["number"] => raw
            .parse::<f64>()
            .map(Value::from)
            .map_err(|_| bad("a number")),
        ["boolean"] => match raw {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(bad("true or false")),
        },
        // A word where a number or a word fits (`--cycle current`) is that
        // word; what starts like JSON was meant as JSON.
        many => serde_json::from_str(raw).or_else(|_| {
            if many.contains(&"string") && !raw.trim_start().starts_with(['{', '[', '"']) {
                Ok(Value::String(raw.to_owned()))
            } else {
                Err(bad("JSON"))
            }
        }),
    }
}

/// The values one CLI word gives a param. For an array param, a word that
/// is itself a JSON array (`--writes '["a.md","b.md"]'`) gives each of its
/// items; a comma-separated list gives each piece when the items cannot hold
/// a comma (`--state read,answered`); any other word is one item, and the
/// flag may be repeated, one value each.
fn parse_values(param: &str, schema: &Value, raw: &str) -> Result<Vec<Value>, RpcError> {
    if types(schema) != ["array"] {
        return Ok(vec![parse_value(param, schema, raw)?]);
    }
    let item = &schema["items"];
    if raw.trim_start().starts_with('[')
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw)
    {
        return items
            .into_iter()
            .map(|v| match v {
                Value::String(s) => parse_value(param, item, &s),
                other => Ok(other),
            })
            .collect();
    }
    if raw.contains(',') && splits_on_commas(item) {
        return raw
            .split(',')
            .map(str::trim)
            .filter(|piece| !piece.is_empty())
            .map(|piece| parse_value(param, item, piece))
            .collect();
    }
    Ok(vec![parse_value(param, item, raw)?])
}

/// Map CLI words after the command to the method's params.
pub fn parse_args<S: AsRef<str>>(def: &MethodDef, args: &[S]) -> Result<Value, RpcError> {
    let usage_hint = || format!("Usage: {}", usage(def, "dispatch-core"));
    let props: Vec<(&String, &Value)> = properties(&def.params).collect();
    let lookup = |flag: &str| {
        props
            .iter()
            .find(|(name, _)| flag_name(name) == flag)
            .copied()
    };
    let mut params = Map::new();
    let mut positional = def.positional.iter();
    let is_list = |name: &&&str| types(&def.params["properties"][**name]) == ["array"];
    let list = def.positional.last().filter(is_list);
    let mut words = args.iter().map(AsRef::as_ref);

    while let Some(word) = words.next() {
        if let Some(flag) = word.strip_prefix("--") {
            let (flag, inline) = match flag.split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (flag, None),
            };
            let (name, schema) = lookup(flag).ok_or_else(|| {
                RpcError::invalid_params(format!("unknown option --{flag}")).hint(usage_hint())
            })?;
            let item_schema = if types(schema) == ["array"] {
                &schema["items"]
            } else {
                schema
            };
            let values = match inline {
                Some(raw) => parse_values(name, schema, raw)?,
                None if is_flag(item_schema) => vec![Value::Bool(true)],
                None => {
                    let raw = words.next().ok_or_else(|| {
                        RpcError::invalid_params(format!("--{flag} needs a value"))
                            .hint(usage_hint())
                    })?;
                    parse_values(name, schema, raw)?
                }
            };
            for value in values {
                insert(&mut params, name, schema, value);
            }
        } else {
            // A list that comes last takes every word that is left.
            let name = positional.next().or(list).ok_or_else(|| {
                RpcError::invalid_params(format!("unexpected argument `{word}`")).hint(usage_hint())
            })?;
            let schema = &def.params["properties"][*name];
            for value in parse_values(name, schema, word)? {
                insert(&mut params, name, schema, value);
            }
        }
    }

    if let Some(missing) = cli_required(def)
        .into_iter()
        .find(|n| !params.contains_key(*n))
    {
        let shown = if def.positional.contains(&missing) {
            format!("<{}>", flag_name(missing))
        } else {
            format!("--{}", flag_name(missing))
        };
        return Err(RpcError::invalid_params(format!("missing {shown}")).hint(usage_hint()));
    }
    Ok(Value::Object(params))
}

/// Array params collect every occurrence; others take the last one.
fn insert(params: &mut Map<String, Value>, name: &str, schema: &Value, value: Value) {
    if types(schema) == ["array"] {
        let slot = params
            .entry(name.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(items) = slot {
            items.push(value);
        }
    } else {
        params.insert(name.to_owned(), value);
    }
}

/// The params a person must type: required ones the CLI does not fill.
fn cli_required(def: &MethodDef) -> Vec<&str> {
    let mut names = required_names(&def.params);
    names.retain(|n| !def.cli_fills.contains(n));
    names
}

/// One line: how to call the command.
pub fn usage(def: &MethodDef, bin: &str) -> String {
    let mut out = format!("{bin} {}", def.command_words().join(" "));
    let required = cli_required(def);
    for name in def.positional {
        let many = types(&def.params["properties"][*name]) == ["array"];
        let shown = format!("<{}>{}", flag_name(name), if many { "..." } else { "" });
        if required.contains(name) {
            let _ = write!(out, " {shown}");
        } else {
            let _ = write!(out, " [{shown}]");
        }
    }
    for (name, schema) in properties(&def.params) {
        if def.positional.contains(&name.as_str()) {
            continue;
        }
        let flag = flag_name(name);
        let shown = if is_flag(schema) {
            format!("--{flag}")
        } else {
            format!(
                "--{flag} <{}>",
                types(schema).first().copied().unwrap_or("json")
            )
        };
        if required.contains(&name.as_str()) {
            let _ = write!(out, " {shown}");
        } else {
            let _ = write!(out, " [{shown}]");
        }
    }
    out
}

/// The full help for one command.
pub fn help(def: &MethodDef, bin: &str) -> String {
    let mut out = format!("Usage: {}\n\n{}\n", usage(def, bin), def.doc.trim_end());
    let params: Vec<_> = properties(&def.params).collect();
    if !params.is_empty() {
        out.push_str("\nInputs:\n");
        let required = cli_required(def);
        for (name, schema) in params {
            let shown = if def.positional.contains(&name.as_str()) {
                format!("<{}>", flag_name(name))
            } else {
                format!("--{}", flag_name(name))
            };
            let need = if required.contains(&name.as_str()) {
                "required"
            } else {
                "optional"
            };
            let what = schema["description"]
                .as_str()
                .unwrap_or("")
                .replace('\n', " ");
            let _ = writeln!(out, "  {shown:<16} {need}. {what}");
        }
    }
    let _ = write!(
        out,
        "\nCalls `{}`. Add --json for the raw result.\n",
        def.name
    );
    out
}

/// Every command with its summary, for `help`.
pub fn list(table: &MethodTable, bin: &str) -> String {
    let rows: Vec<(String, &str)> = table
        .methods()
        .map(|def| {
            (
                format!("{bin} {}", def.command_words().join(" ")),
                def.summary(),
            )
        })
        .collect();
    let width = rows.iter().map(|(cmd, _)| cmd.len()).max().unwrap_or(0);
    rows.iter().fold(String::new(), |mut out, (cmd, summary)| {
        let _ = writeln!(out, "  {cmd:<width$}  {summary}");
        out
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn states() -> Value {
        json!({ "type": ["array", "null"], "items": { "oneOf": [
            { "type": "string", "const": "held" },
            { "type": "string", "const": "read" },
            { "type": "string", "const": "answered" },
        ]}})
    }

    #[test]
    fn an_array_of_an_enum_takes_a_word_a_comma_list_or_a_json_array() {
        let s = states();
        assert_eq!(parse_values("state", &s, "read").unwrap(), [json!("read")]);
        assert_eq!(
            parse_values("state", &s, "read, answered").unwrap(),
            [json!("read"), json!("answered")]
        );
        assert_eq!(
            parse_values("state", &s, r#"["read","held"]"#).unwrap(),
            [json!("read"), json!("held")]
        );
        let nums = json!({ "type": "array", "items": { "type": "integer" } });
        assert_eq!(
            parse_values("n", &nums, "1,2").unwrap(),
            [json!(1), json!(2)]
        );
    }

    #[test]
    fn an_enum_takes_a_word_or_a_json_quoted_word_and_free_text_keeps_its_quotes() {
        let mode = json!({ "oneOf": [
            { "type": "string", "const": "manual" },
            { "type": "string", "const": "bypassPermissions" },
        ]});
        assert_eq!(
            parse_value("mode", &mode, "bypassPermissions").unwrap(),
            json!("bypassPermissions")
        );
        assert_eq!(
            parse_value("mode", &mode, "\"bypassPermissions\"").unwrap(),
            json!("bypassPermissions")
        );
        let text = json!({ "type": "string" });
        assert_eq!(
            parse_value("body", &text, "\"quoted\" words").unwrap(),
            json!("\"quoted\" words")
        );
        assert_eq!(
            parse_value("body", &text, "\"hi\"").unwrap(),
            json!("\"hi\"")
        );
    }

    #[test]
    fn a_number_or_a_word_takes_either_as_typed() {
        for cycle in [
            json!({ "type": ["integer", "string"] }),
            json!({ "anyOf": [{ "type": "integer" }, { "type": "string" }, { "type": "null" }] }),
        ] {
            let of = |raw: &str| parse_value("cycle", &cycle, raw);
            assert_eq!(of("current").unwrap(), json!("current"));
            assert_eq!(of("\"current\"").unwrap(), json!("current"));
            assert_eq!(of("3").unwrap(), json!(3));
            assert!(of("{\"n\":").is_err(), "broken JSON is refused as JSON");
        }
        let object = json!({ "type": ["integer", "object"] });
        assert!(parse_value("x", &object, "current").is_err());
    }

    #[test]
    fn free_text_items_never_split_on_commas() {
        let text = json!({ "type": "array", "items": { "type": "string" } });
        assert_eq!(
            parse_values("choices", &text, "Yes, ship it").unwrap(),
            [json!("Yes, ship it")]
        );
    }
}
