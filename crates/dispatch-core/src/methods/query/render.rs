//! `task.query`'s answer as text for a person.

use std::fmt::Write as _;

use serde_json::Value;

/// The CSV when asked for; else each group with its count and tasks, or
/// the tasks alone.
pub fn answer(v: &Value) -> String {
    if let Some(csv) = v["csv"].as_str() {
        return csv.trim_end().to_owned();
    }
    let tasks = v["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
    let total = v["total"].as_u64().unwrap_or(0);
    if total == 0 {
        return "No tasks match.".into();
    }
    let mut out = String::new();
    match v["groups"].as_array().filter(|g| !g.is_empty()) {
        Some(groups) => groups.iter().for_each(|g| group(&mut out, g, tasks, 0)),
        None => tasks.iter().for_each(|t| line(&mut out, t, 0)),
    }
    if (tasks.len() as u64) < total {
        let _ = writeln!(out, "… {} of {total} shown", tasks.len());
    }
    out.trim_end().to_owned()
}

fn group(out: &mut String, g: &Value, tasks: &[Value], depth: usize) {
    let key = g["key"].as_str().unwrap_or("(none)");
    let _ = writeln!(out, "{}{key} ({})", "  ".repeat(depth), g["count"]);
    match g["subGroups"].as_array().filter(|s| !s.is_empty()) {
        Some(subs) => subs.iter().for_each(|s| group(out, s, tasks, depth + 1)),
        None => {
            for i in g["rows"].as_array().into_iter().flatten() {
                if let Some(t) = i.as_u64().and_then(|i| tasks.get(usize::try_from(i).ok()?)) {
                    line(out, t, depth + 1);
                }
            }
        }
    }
}

fn line(out: &mut String, t: &Value, depth: usize) {
    let f = |name: &str| t["fields"][name].as_str().unwrap_or("").to_owned();
    let _ = writeln!(
        out,
        "{}{}  {}  [{}] {}",
        "  ".repeat(depth),
        t["id"].as_str().unwrap_or(""),
        f("title"),
        f("status"),
        f("priority"),
    );
}
