//! The only-grows rule: compare the current schema with the released one and
//! name every change that would break a client written against the release.
//!
//! Inputs (params) may only accept more: no removed or newly required
//! params, no narrowed types. Outputs (results, events) may only promise
//! more: no removed fields, no field that may now be missing or `null`, no
//! new types. An output enum may gain values; clients must tolerate words
//! they do not know.

use std::collections::BTreeSet;

use serde_json::Value;

/// Every breaking change from `released` to `current`, as sentences. Empty
/// means a client of the release still works.
pub fn breaking_changes(released: &Value, current: &Value) -> Vec<String> {
    let mut out = Vec::new();
    methods(&mut out, released, current);
    events(&mut out, released, current);
    error_kinds(&mut out, released, current);
    out
}

fn named<'a>(list: &'a Value, name: &str) -> Option<&'a Value> {
    list.as_array()?.iter().find(|item| item["name"] == name)
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn methods(out: &mut Vec<String>, released: &Value, current: &Value) {
    for old in items(&released["methods"]) {
        let name = old["name"].as_str().unwrap_or("?");
        let Some(new) = named(&current["methods"], name) else {
            out.push(format!("method `{name}` was removed"));
            continue;
        };
        for old_param in items(&old["params"]) {
            let param = old_param["name"].as_str().unwrap_or("?");
            let at = format!("`{name}` param `{param}`");
            let Some(new_param) = named(&new["params"], param) else {
                out.push(format!("{at} was removed"));
                continue;
            };
            if new_param["required"] == true && old_param["required"] != true {
                out.push(format!("{at} became required"));
            }
            input(out, &at, &old_param["schema"], &new_param["schema"]);
        }
        for new_param in items(&new["params"]) {
            let param = new_param["name"].as_str().unwrap_or("?");
            if new_param["required"] == true && named(&old["params"], param).is_none() {
                out.push(format!("`{name}` has a new required param `{param}`"));
            }
        }
        output(
            out,
            &format!("`{name}` result"),
            &old["result"]["schema"],
            &new["result"]["schema"],
        );
    }
}

fn events(out: &mut Vec<String>, released: &Value, current: &Value) {
    for old in items(&released["x-events"]) {
        let name = old["name"].as_str().unwrap_or("?");
        match named(&current["x-events"], name) {
            None => out.push(format!("event `{name}` was removed")),
            Some(new) => output(
                out,
                &format!("event `{name}`"),
                &old["schema"],
                &new["schema"],
            ),
        }
    }
}

fn error_kinds(out: &mut Vec<String>, released: &Value, current: &Value) {
    for old in items(&released["x-error-kinds"]) {
        let kind = old["kind"].as_str().unwrap_or("?");
        let new = items(&current["x-error-kinds"]).find(|k| k["kind"] == kind);
        match new {
            None => out.push(format!("error kind `{kind}` was removed")),
            Some(new) if new["code"] != old["code"] || new["exitCode"] != old["exitCode"] => {
                out.push(format!("error kind `{kind}` changed its code or exit code"));
            }
            Some(_) => {}
        }
    }
}

/// The parts of a schema the rule looks at, with `anyOf`/`oneOf` branches
/// merged (schemars writes `Option<T>` as `anyOf: [T, null]`).
#[derive(Default)]
struct Shape<'a> {
    /// Empty means any type.
    types: BTreeSet<&'a str>,
    object: Option<&'a Value>,
    items: Option<&'a Value>,
    values: Option<Vec<&'a Value>>,
}

fn shape(schema: &Value) -> Shape<'_> {
    let mut s = Shape::default();
    collect(schema, &mut s);
    s
}

fn collect<'a>(schema: &'a Value, s: &mut Shape<'a>) {
    match &schema["type"] {
        Value::String(t) => {
            s.types.insert(t);
        }
        Value::Array(ts) => s.types.extend(ts.iter().filter_map(Value::as_str)),
        _ => {}
    }
    if let Some(values) = schema["enum"].as_array() {
        s.values.get_or_insert_with(Vec::new).extend(values);
    }
    if let Some(value) = schema.get("const") {
        s.values.get_or_insert_with(Vec::new).push(value);
    }
    if schema.get("properties").is_some() {
        s.object = Some(schema);
    }
    if schema.get("items").is_some() {
        s.items = Some(&schema["items"]);
    }
    for key in ["anyOf", "oneOf"] {
        for branch in items(&schema[key]) {
            collect(branch, s);
        }
    }
}

/// Whether a set of types accepts every value of type `t`.
fn accepts(types: &BTreeSet<&str>, t: &str) -> bool {
    types.is_empty() || types.contains(t) || (t == "integer" && types.contains("number"))
}

/// The new input schema must accept everything the old one did.
fn input(out: &mut Vec<String>, at: &str, old: &Value, new: &Value) {
    let (o, n) = (shape(old), shape(new));
    if !n.types.is_empty() && (o.types.is_empty() || o.types.iter().any(|t| !accepts(&n.types, t)))
    {
        out.push(format!("{at} no longer accepts {:?}", o.types));
    }
    if let Some(new_values) = &n.values {
        let narrowed = match &o.values {
            Some(old_values) => old_values.iter().any(|v| !new_values.contains(v)),
            // It took any value of its type; now only a list.
            None => true,
        };
        if narrowed {
            out.push(format!("{at} no longer accepts every value it did"));
        }
    }
    if let (Some(oo), Some(no)) = (o.object, n.object) {
        let old_required = required(oo);
        for name in required(no) {
            if !old_required.contains(&name) {
                out.push(format!("{at} field `{name}` became required"));
            }
        }
        for (name, old_field) in props(oo) {
            match no["properties"].get(name) {
                Some(new_field) => input(out, &format!("{at}.{name}"), old_field, new_field),
                None if no["additionalProperties"] == false => {
                    out.push(format!("{at} field `{name}` was removed"));
                }
                None => {}
            }
        }
    }
    if let (Some(oi), Some(ni)) = (o.items, n.items) {
        input(out, &format!("{at}[]"), oi, ni);
    }
}

/// The new output schema must promise everything the old one did.
fn output(out: &mut Vec<String>, at: &str, old: &Value, new: &Value) {
    let (o, n) = (shape(old), shape(new));
    if !o.types.is_empty() && (n.types.is_empty() || n.types.iter().any(|t| !accepts(&o.types, t)))
    {
        out.push(format!(
            "{at} may now be {:?}, not only {:?}",
            n.types, o.types
        ));
    }
    if let (Some(oo), Some(no)) = (o.object, n.object) {
        let new_required = required(no);
        for name in required(oo) {
            if !new_required.contains(&name) && no["properties"].get(name).is_some() {
                out.push(format!("{at} field `{name}` may now be missing"));
            }
        }
        for (name, old_field) in props(oo) {
            match no["properties"].get(name) {
                Some(new_field) => output(out, &format!("{at}.{name}"), old_field, new_field),
                None => out.push(format!("{at} field `{name}` was removed")),
            }
        }
    }
    if let (Some(oi), Some(ni)) = (o.items, n.items) {
        output(out, &format!("{at}[]"), oi, ni);
    }
}

fn required(schema: &Value) -> Vec<&str> {
    items(&schema["required"])
        .filter_map(Value::as_str)
        .collect()
}

fn props(schema: &Value) -> impl Iterator<Item = (&String, &Value)> {
    schema["properties"].as_object().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn api(params: &Value, result: &Value) -> Value {
        json!({
            "methods": [{ "name": "thing.get", "params": params, "result": { "schema": result } }],
            "x-events": [],
            "x-error-kinds": [{ "kind": "parse", "code": -32700, "exitCode": 65 }],
        })
    }

    fn text() -> Value {
        json!({ "type": "string" })
    }

    fn base() -> Value {
        api(
            &json!([{ "name": "id", "required": true, "schema": text() }]),
            &json!({
                "type": "object",
                "properties": { "id": text(), "name": text() },
                "required": ["id", "name"]
            }),
        )
    }

    #[test]
    fn the_same_schema_is_compatible() {
        assert_eq!(breaking_changes(&base(), &base()), Vec::<String>::new());
    }

    #[test]
    fn adding_an_optional_input_and_an_output_field_is_growth() {
        let grown = api(
            &json!([
                { "name": "id", "required": true, "schema": text() },
                { "name": "verbose", "required": false, "schema": { "type": "boolean" } }
            ]),
            &json!({
                "type": "object",
                "properties": { "id": text(), "name": text(), "extra": text() },
                "required": ["id", "name", "extra"]
            }),
        );
        assert_eq!(breaking_changes(&base(), &grown), Vec::<String>::new());
    }

    #[test]
    fn removing_a_result_field_breaks_and_says_why() {
        let mut cur = base();
        cur["methods"][0]["result"]["schema"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("name");
        cur["methods"][0]["result"]["schema"]["required"] = json!(["id"]);
        assert_eq!(
            breaking_changes(&base(), &cur),
            ["`thing.get` result field `name` was removed"]
        );
    }

    #[test]
    fn adding_a_required_input_breaks_and_says_why() {
        let mut cur = base();
        cur["methods"][0]["params"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "scope", "required": true, "schema": text() }));
        assert_eq!(
            breaking_changes(&base(), &cur),
            ["`thing.get` has a new required param `scope`"]
        );
    }

    #[test]
    fn removing_a_method_or_a_param_breaks() {
        let mut cur = base();
        cur["methods"][0]["params"] = json!([]);
        assert_eq!(
            breaking_changes(&base(), &cur),
            ["`thing.get` param `id` was removed"]
        );
        let mut cur = base();
        cur["methods"] = json!([]);
        assert_eq!(
            breaking_changes(&base(), &cur),
            ["method `thing.get` was removed"]
        );
    }

    #[test]
    fn an_output_that_may_now_be_null_breaks() {
        let mut cur = base();
        cur["methods"][0]["result"]["schema"]["properties"]["name"] =
            json!({ "type": ["string", "null"] });
        let changes = breaking_changes(&base(), &cur);
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert!(
            changes[0].contains("`thing.get` result.name may now be"),
            "{changes:?}"
        );
    }

    #[test]
    fn an_input_that_now_takes_null_too_is_growth() {
        let mut cur = base();
        cur["methods"][0]["params"][0]["schema"] = json!({ "type": ["string", "null"] });
        assert_eq!(breaking_changes(&base(), &cur), Vec::<String>::new());
    }

    #[test]
    fn narrowing_an_input_type_breaks() {
        let mut cur = base();
        cur["methods"][0]["params"][0]["schema"] = json!({ "type": "integer" });
        assert_eq!(breaking_changes(&base(), &cur).len(), 1);
    }

    #[test]
    fn removing_an_error_kind_breaks() {
        let mut cur = base();
        cur["x-error-kinds"] = json!([]);
        assert_eq!(
            breaking_changes(&base(), &cur),
            ["error kind `parse` was removed"]
        );
    }
}
