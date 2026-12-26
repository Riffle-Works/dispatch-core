//! The OpenRPC document, generated from the method table.

use serde_json::{Value, json};

use crate::methods::{MethodDef, MethodTable};
use crate::rpc::ErrorKind;

/// The API's version in the schema. It changes only if the API ever has to
/// break, which the only-grows test exists to prevent.
pub const API_VERSION: &str = "1";

/// The whole API as an OpenRPC 1.3 document.
pub fn openrpc(title: &str, table: &MethodTable) -> Value {
    let methods: Vec<Value> = table.methods().map(method_doc).collect();
    let errors: Vec<Value> = ErrorKind::ALL
        .iter()
        .map(|k| json!({ "kind": k.as_str(), "code": k.code(), "exitCode": k.exit_code() }))
        .collect();
    let events: Vec<Value> = table
        .events()
        .map(|e| {
            json!({
                "name": e.name,
                "summary": e.doc.lines().next().unwrap_or(""),
                "description": e.doc,
                "apply": e.apply,
                "schema": (e.data)(),
            })
        })
        .collect();
    json!({
        "openrpc": "1.3.2",
        "info": { "title": title, "version": API_VERSION },
        "methods": methods,
        "x-events": events,
        "x-error-kinds": errors,
    })
}

fn method_doc(def: &MethodDef) -> Value {
    let required = required_names(&def.params);
    let params: Vec<Value> = properties(&def.params)
        .map(|(name, schema)| {
            json!({ "name": name, "required": required.contains(&name.as_str()), "schema": schema })
        })
        .collect();
    let mut doc = json!({
        "name": def.name,
        "summary": def.summary(),
        "description": def.doc,
        "paramStructure": "by-name",
        "x-access": def.access,
        "params": params,
        "result": { "name": "result", "schema": *def.result },
    });
    if def.phone {
        doc["x-phone"] = Value::Bool(true);
    }
    doc
}

/// The `properties` of an object schema, in declaration order.
pub fn properties(schema: &Value) -> impl Iterator<Item = (&String, &Value)> {
    schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.iter())
}

/// The names an object schema lists as `required`.
pub fn required_names(schema: &Value) -> Vec<&str> {
    schema["required"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}
