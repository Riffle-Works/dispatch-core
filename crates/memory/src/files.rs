//! The memory files agents keep themselves: Claude Code's auto-memory
//! folder, a `MEMORY.md` index and one Markdown file per entry with YAML
//! frontmatter. Rendering and parsing are inverse on what Dispatch keeps
//! (title and body), so a round trip loses nothing.
//!
//! Frontmatter is never trusted: scope, trust and kind come from the core,
//! not from a file an agent could edit.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::{BODY_BYTES, Entry, Kind, Scope, TITLE_BYTES, Trust, cut};
use crate::render::{inline, untrusted_block};

pub const INDEX_FILE: &str = "MEMORY.md";
const INDEX_HEADER: &str = "Managed by Dispatch. Add a memory as a new file here. Changes to team and project entries become proposals, which a human reviews\nunless policy approves them. Lines marked unreviewed were written by an agent.";
const FRONTMATTER_BYTES: usize = 4096;

/// A topic file read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub title: String,
    pub body: String,
    /// The body before any cut.
    pub full_body: String,
    pub kind: Kind,
    /// Narrowed to this project (`project` and `reference` files).
    pub project_only: bool,
}

/// Claude's word for a kind.
fn claude_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Preference => "feedback",
        Kind::Reference => "reference",
        _ => "project",
    }
}

/// A line already escaped once gets one more backslash, so parsing (which
/// removes one) gives it back.
fn escaped(line: &str) -> bool {
    let t = line.trim_start_matches('\\');
    line.starts_with('\\') && {
        let t = t.trim_start();
        let hashes = t.len() - t.trim_start_matches('#').len();
        ((1..=6).contains(&hashes) && t[hashes..].starts_with([' ', '\t'])) || t.starts_with("~~~~")
    }
}

/// An entry as its topic file, `<id>.md`.
pub fn render_entry(e: &Entry) -> String {
    let note = match e.trust {
        Trust::Agent => "unreviewed: an agent wrote this and no human has checked it.".to_owned(),
        Trust::Confirmed => format!(
            "confirmed by {}.",
            e.decided_by.as_deref().unwrap_or("a human")
        ),
        Trust::Human => "written by a human.".to_owned(),
    };
    let scope = match e.scope {
        Scope::Team => "team",
        Scope::Personal => "personal",
    };
    let trust = serde_json::to_value(e.trust).unwrap_or_default();
    let body: Vec<String> = e
        .body
        .replace("\r\n", "\n")
        .lines()
        .map(|l| {
            if escaped(l) {
                format!("\\{l}")
            } else {
                l.to_owned()
            }
        })
        .collect();
    format!(
        "---\nname: {}\ndescription: {}\nmetadata:\n  node_type: memory\n  type: {}\n  dispatch:\n    handle: \"{}\"\n    scope: {scope}\n    kind: {}\n    trust: {}\n    rev: {}\n---\n\n> Dispatch memory {} · {scope} {} · by {} · {note}\n\n{}\n",
        e.id,
        Value::from(inline(&e.title)),
        claude_type(e.kind),
        e.handle,
        e.kind.word(),
        trust.as_str().unwrap_or(""),
        e.rev,
        e.handle,
        e.kind.word(),
        inline(&e.author),
        untrusted_block(&body.join("\n")),
    )
}

/// The frontmatter and the rest. Unreadable or oversized frontmatter is
/// treated as absent (oversized) or as body (unreadable).
fn split_frontmatter(text: &str) -> (Value, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (Value::Null, text);
    };
    let Some(end) = rest
        .find("\n---")
        .filter(|&i| rest[i + 4..].is_empty() || rest[i + 4..].starts_with(['\n', ' ', '\t']))
    else {
        return (Value::Null, text);
    };
    let after = rest[end + 4..].split_once('\n').map_or("", |(_, b)| b);
    if end > FRONTMATTER_BYTES {
        return (Value::Null, after);
    }
    match serde_norway::from_str::<Value>(&rest[..end]) {
        Ok(v) if v.is_object() => (v, after),
        _ => (Value::Null, text),
    }
}

/// Read a topic file. `link_text` is what `MEMORY.md` calls it, if anything.
pub fn parse_entry(text: &str, file_name: &str, link_text: Option<&str>) -> Parsed {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let (front, rest) = split_frontmatter(&text);
    let mut lines: Vec<&str> = rest.lines().skip_while(|l| l.trim().is_empty()).collect();
    if lines
        .first()
        .is_some_and(|l| l.starts_with("> Dispatch memory #"))
    {
        lines.remove(0);
        while lines.first().is_some_and(|l| l.trim().is_empty()) {
            lines.remove(0);
        }
    }
    let body: Vec<&str> = lines
        .iter()
        .map(|l| if escaped(l) { &l[1..] } else { l })
        .collect();
    let full_body = body.join("\n").trim_end().to_owned();
    let body = if full_body.len() > BODY_BYTES {
        let kept = cut(&full_body, BODY_BYTES - 100);
        let kept = kept.rfind('\n').map_or(kept, |i| &kept[..i]);
        format!(
            "{kept}\n[truncated by Dispatch: {} bytes; long-form belongs in Docs]",
            full_body.len()
        )
    } else {
        full_body.clone()
    };
    let text_of = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let stem = file_name.strip_suffix(".md").unwrap_or(file_name);
    let title = text_of(&front["description"])
        .or_else(|| {
            link_text
                .map(str::to_owned)
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| text_of(&front["name"]))
        .or_else(|| {
            full_body
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && *l != "---")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| stem.to_owned());
    let kind_word = text_of(&front["metadata"]["type"]).or_else(|| text_of(&front["type"]));
    let (kind, project_only) = match kind_word.as_deref() {
        Some("user" | "feedback") => (Kind::Preference, false),
        Some("reference") => (Kind::Reference, true),
        Some("project") => (Kind::Fact, true),
        _ => (Kind::Fact, false),
    };
    Parsed {
        title: cut(&inline(&title), TITLE_BYTES).to_owned(),
        body,
        full_body,
        kind,
        project_only,
    }
}

/// `MEMORY.md` for ranked entries, within `budget` bytes. No overflow line;
/// the first line that does not fit ends it.
pub fn render_index(entries: &[&Entry], budget: usize) -> String {
    let mut out = INDEX_HEADER.to_owned();
    for e in entries {
        let title = inline(&e.title)
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        let mut line = format!("- [{title}]({}.md) — {}", e.id, e.kind.word());
        if e.unreviewed() {
            line.push_str(" · unreviewed");
        }
        if out.len() + line.len() + 1 > budget {
            break;
        }
        out.push('\n');
        out.push_str(&line);
    }
    out.push('\n');
    out
}

/// The Markdown links in a line: `(text, target)`, skipping escaped `\[`.
fn links(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' && (i == 0 || chars[i - 1] != '\\') {
            let mut j = i + 1;
            let mut text = String::new();
            while j < chars.len() && chars[j] != ']' {
                if chars[j] == '\\' && j + 1 < chars.len() {
                    j += 1;
                }
                text.push(chars[j]);
                j += 1;
            }
            let close = (j + 1 < chars.len() && chars[j + 1] == '(')
                .then(|| chars[j + 2..].iter().position(|c| *c == ')'))
                .flatten();
            if let Some(close) = close {
                let target: String = chars[j + 2..j + 2 + close].iter().collect();
                let target = target.trim_matches(['<', '>']);
                let target = target
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("./");
                out.push((text, target.to_owned()));
                i = j + 2 + close;
            }
        }
        i += 1;
    }
    out
}

/// What `MEMORY.md` says: the titles it gives existing files, and its
/// lines that name no file, which become entries of their own.
pub fn read_index(text: &str, files: &[String]) -> (BTreeMap<String, String>, Vec<String>) {
    let mut titles = BTreeMap::new();
    let mut loose = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("Managed by Dispatch")
            || line.starts_with("unless policy approves")
        {
            continue;
        }
        let found = links(line);
        let known: Vec<&(String, String)> =
            found.iter().filter(|(_, t)| files.contains(t)).collect();
        for (text, target) in &known {
            titles.entry(target.clone()).or_insert_with(|| text.clone());
        }
        if !known.is_empty() {
            continue;
        }
        let mut plain = line
            .trim_start_matches(['-', '*', '+'])
            .trim_start()
            .to_owned();
        for (text, target) in &found {
            plain = plain.replace(&format!("[{text}]({target})"), text);
        }
        let plain = inline(&plain);
        if !plain.is_empty() {
            loose.push(plain);
        }
    }
    (titles, loose)
}
