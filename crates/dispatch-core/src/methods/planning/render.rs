//! How the CLI prints the planning answers people read in a terminal. Every
//! other planning answer prints as JSON.

use serde_json::Value;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn none_if_empty(lines: &[String], empty: &str) -> String {
    if lines.is_empty() {
        empty.to_owned()
    } else {
        lines.join("\n")
    }
}

/// `p-1 project Orion: on_track, 2/5 done, 4 days left`.
pub fn progress(v: &Value) -> String {
    let lines: Vec<String> = list(&v["containers"])
        .map(|c| {
            let a = &c["assessment"];
            let p = &a["progress"];
            let left = a["daysLeft"]
                .as_i64()
                .map_or_else(|| "no date".to_owned(), |d| format!("{d} days left"));
            format!(
                "{} {} {}: {}, {}/{} done, {left}",
                s(&c["id"]),
                s(&c["kind"]),
                s(&c["title"]),
                s(&a["status"]),
                p["completed"],
                p["scope"]
            )
        })
        .collect();
    none_if_empty(&lines, "No initiatives, projects or milestones.")
}

pub fn rubric(v: &Value) -> String {
    let lines: Vec<String> = list(&v["milestones"])
        .map(|m| {
            let gaps: Vec<&str> = list(&m["rubric"]["gaps"]).map(s).collect();
            let verdict = if gaps.is_empty() {
                "ready".to_owned()
            } else {
                format!("missing {}", gaps.join(", "))
            };
            format!("{} {}: {verdict}", s(&m["id"]), s(&m["title"]))
        })
        .collect();
    none_if_empty(&lines, "No milestones.")
}

pub fn allocation(v: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    for p in list(&v["projects"]) {
        lines.push(format!(
            "{} {}: {}",
            s(&p["project"]),
            s(&p["title"]),
            s(&p["outcome"])
        ));
        for a in list(&p["actions"]) {
            let over = if a["overCapacity"] == true {
                " (past capacity)"
            } else {
                ""
            };
            lines.push(format!("  {} → {}{over}", s(&a["task"]), s(&a["assignee"])));
        }
    }
    for l in list(&v["people"]) {
        let cap = l["capacity"]
            .as_f64()
            .map_or_else(|| "no capacity".to_owned(), |c| format!("of {c}"));
        lines.push(format!(
            "{}: {} points {cap}",
            s(&l["person"]),
            l["planned"]
        ));
    }
    none_if_empty(&lines, "No projects.")
}

pub fn run(v: &Value) -> String {
    let mut lines = vec![format!(
        "Assigned {}, {} failed.",
        v["assigned"], v["failed"]
    )];
    for i in list(&v["items"]) {
        let note = i["note"]
            .as_str()
            .map_or(String::new(), |n| format!(": {n}"));
        lines.push(format!(
            "  {} → {} {}{note}",
            s(&i["task"]),
            s(&i["assignee"]),
            s(&i["outcome"])
        ));
    }
    lines.join("\n")
}

pub fn digest(v: &Value) -> String {
    let mut lines = Vec::new();
    let changed = &v["changed"];
    for key in ["created", "completed", "canceled", "started", "updated"] {
        let ids: Vec<&str> = list(&changed[key]).map(|m| s(&m["id"])).collect();
        if !ids.is_empty() {
            lines.push(format!("{key}: {}", ids.join(", ")));
        }
    }
    for n in list(&v["notices"]) {
        let why: Vec<&str> = list(&n["lines"]).map(s).collect();
        lines.push(format!(
            "{} {} {}: {}",
            s(&n["kind"]),
            s(&n["subject"]),
            s(&n["title"]),
            why.join("; ")
        ));
    }
    none_if_empty(&lines, "Nothing changed and nothing is at risk.")
}

pub fn audit(v: &Value) -> String {
    let lines: Vec<String> = list(&v["warnings"])
        .map(|w| {
            format!(
                "{} {}: {}",
                s(&w["kind"]),
                s(&w["subject"]),
                s(&w["detail"])
            )
        })
        .collect();
    none_if_empty(&lines, "No warnings.")
}
