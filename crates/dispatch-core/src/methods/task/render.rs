//! Results as text for a person.

use std::fmt::Write as _;

use serde_json::Value;

// ---- rendering for people ----

pub fn field<'v>(task: &'v Value, name: &str) -> &'v str {
    task["fields"][name].as_str().unwrap_or("")
}

pub fn render_one(task: &Value) -> String {
    format!(
        "{}  {}  [{}]",
        task["id"].as_str().unwrap_or(""),
        field(task, "title"),
        field(task, "status")
    )
}

pub fn render_full(task: &Value) -> String {
    let mut out = render_one(task);
    for name in ["kind", "priority", "assignee", "parent", "milestone"] {
        let v = &task["fields"][name];
        if !v.is_null() && v != "none" && v != "" {
            let _ = write!(
                out,
                "\n  {name}: {}",
                v.as_str().map_or_else(|| v.to_string(), str::to_owned)
            );
        }
    }
    for name in ["labels", "blockedBy", "writes"] {
        if let Some(list) = task["fields"][name].as_array().filter(|a| !a.is_empty()) {
            let items: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
            let _ = write!(out, "\n  {name}: {}", items.join(", "));
        }
    }
    let body = field(task, "body").trim();
    if !body.is_empty() {
        out.push_str("\n\n");
        out.push_str(body);
    }
    for record in task["records"].as_array().into_iter().flatten() {
        let entry = record["entry"]
            .as_str()
            .map_or_else(|| record["entry"].to_string(), str::to_owned);
        let _ = write!(
            out,
            "\n\n{} by {}:\n{entry}",
            record["kind"].as_str().unwrap_or(""),
            record["actor"].as_str().unwrap_or("")
        );
    }
    out
}

pub fn render_list(v: &Value) -> String {
    let tasks = v["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
    if tasks.is_empty() {
        return "No tasks.".into();
    }
    tasks.iter().map(render_one).collect::<Vec<_>>().join("\n")
}

pub fn render_next(v: &Value) -> String {
    let tasks = v["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
    if tasks.is_empty() {
        return "Nothing is ready.".into();
    }
    tasks
        .iter()
        .map(|t| {
            let why: Vec<&str> = t["factors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["detail"].as_str())
                .collect();
            format!(
                "{:.2}  {}  {}  ({})",
                t["score"].as_f64().unwrap_or(0.0),
                t["id"].as_str().unwrap_or(""),
                t["title"].as_str().unwrap_or(""),
                why.join("; ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
