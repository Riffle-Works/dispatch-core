//! Doc results as text for a person.

use std::fmt::Write as _;

pub fn saved(v: &serde_json::Value) -> String {
    let doc = &v["doc"];
    let mut out = format!(
        "{} {} rev {}",
        v["outcome"].as_str().unwrap_or(""),
        doc["handle"].as_str().unwrap_or(""),
        doc["rev"]
    );
    if let Some(p) = v["proposal"].as_str() {
        let _ = write!(out, "\n  proposed for review as {p}");
    }
    if let Some(r) = v["reason"].as_str() {
        let _ = write!(out, "\n  {r}");
    }
    out
}

pub fn list(v: &serde_json::Value) -> String {
    let docs = v["docs"].as_array().map(Vec::as_slice).unwrap_or_default();
    if docs.is_empty() {
        return "no docs".into();
    }
    docs.iter()
        .map(|d| {
            format!(
                "- {} · {} · {}{} · rev {}: {}",
                d["handle"].as_str().unwrap_or(""),
                d["scope"].as_str().unwrap_or(""),
                d["status"].as_str().unwrap_or(""),
                if d["unreviewed"] == true {
                    " · unreviewed"
                } else {
                    ""
                },
                d["rev"],
                d["title"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A tree, one doc per line, pages indented under their parent.
pub fn tree(v: &serde_json::Value) -> String {
    fn walk(out: &mut Vec<String>, nodes: &serde_json::Value, depth: usize) {
        for n in nodes.as_array().into_iter().flatten() {
            let d = &n["doc"];
            out.push(format!(
                "{}- {} · {}: {}",
                "  ".repeat(depth),
                d["handle"].as_str().unwrap_or(""),
                d["status"].as_str().unwrap_or(""),
                d["title"].as_str().unwrap_or("")
            ));
            walk(out, &n["children"], depth + 1);
        }
    }
    let mut out = Vec::new();
    walk(&mut out, &v["docs"], 0);
    if out.is_empty() {
        return "no docs".into();
    }
    out.join("\n")
}
