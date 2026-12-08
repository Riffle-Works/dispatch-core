//! Mentions (F2): who and what a Markdown text names, and the backlinks
//! those names make, as pure functions.
//!
//! A text mentions a person (`@handle`), a task by id (`t-3f9a1c`) or by
//! key (`DIS-123`), and a doc (`doc:<slug>`). Code spans and fenced blocks
//! mention nothing, so pasted code never pings anyone. Backlinks are read,
//! not stored: a task's "mentioned in" is every live task body and comment
//! on the board that mentions it.
//!
//! Owned by lane F (F2) of `docs/plans/2026-12-06-linear-parity.md`.

use schemars::JsonSchema;
use serde::Serialize;

use crate::rules::Board;

/// One thing a text names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", tag = "type", content = "value")]
pub enum Mention {
    /// `@handle`.
    Person(String),
    /// A task id: `t-` (or `e-` for a project, milestone or initiative)
    /// and hex.
    Task(String),
    /// A task key, `DIS-123`.
    Key { prefix: String, number: u64 },
    /// `doc:<slug>`.
    Doc(String),
}

/// What a backlink search looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A task, by id and, when it has one, its number (any key with that
    /// number names it).
    Task {
        id: String,
        number: Option<u64>,
    },
    Person(String),
    Doc(String),
}

impl Target {
    fn named_by(&self, m: &Mention) -> bool {
        match (self, m) {
            (Target::Task { id, .. }, Mention::Task(t)) => id == t,
            (Target::Task { number, .. }, Mention::Key { number: n, .. }) => *number == Some(*n),
            (Target::Person(h), Mention::Person(p)) => h == p,
            (Target::Doc(s), Mention::Doc(d)) => s == d,
            _ => false,
        }
    }
}

/// Where a target is mentioned: a task's body or title, or one of its
/// comments (`seq:<n>` for one appended as a task record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Backlink {
    pub task: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Everything `text` mentions, each once, in the order first written.
pub fn parse(text: &str) -> Vec<Mention> {
    let mut found = Vec::new();
    let mut fence: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let marker: String = trimmed
            .chars()
            .take_while(|c| *c == '`' || *c == '~')
            .collect();
        if let Some(open) = &fence {
            if trimmed.starts_with(open.as_str())
                && trimmed
                    .trim_end()
                    .chars()
                    .all(|c| c == open.chars().next().unwrap_or('`'))
            {
                fence = None;
            }
            continue;
        }
        if marker.len() >= 3
            && marker
                .chars()
                .all(|c| c == marker.chars().next().unwrap_or('`'))
        {
            fence = Some(marker);
            continue;
        }
        for m in words(&outside_code(line)) {
            if !found.contains(&m) {
                found.push(m);
            }
        }
    }
    found
}

/// The line with every inline code span blanked out.
fn outside_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|c| **c == '`').count();
        // Find the closing run of the same length.
        let mut j = i + run;
        let mut close = None;
        while j < chars.len() {
            if chars[j] == '`' {
                let r = chars[j..].iter().take_while(|c| **c == '`').count();
                if r == run {
                    close = Some(j + r);
                    break;
                }
                j += r;
            } else {
                j += 1;
            }
        }
        if let Some(end) = close {
            out.push(' ');
            i = end;
        } else {
            // An unclosed run is literal backticks.
            out.extend(std::iter::repeat_n('`', run));
            i += run;
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Mentions in plain text (code already removed).
fn words(text: &str) -> Vec<Mention> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let before_ok =
            i == 0 || !(is_word(chars[i - 1]) || matches!(chars[i - 1], '-' | '.' | '@' | ':'));
        if !before_ok {
            i += 1;
            continue;
        }
        let rest: String = chars[i..].iter().collect();
        if let Some((m, len)) = person(&rest)
            .or_else(|| task_id(&rest))
            .or_else(|| key(&rest))
            .or_else(|| doc(&rest))
        {
            out.push(m);
            i += len;
        } else {
            i += 1;
        }
    }
    out
}

/// The leading run of `rest` whose chars pass `ok`, and its length in
/// chars, ending at a word boundary.
fn run(rest: &str, ok: impl Fn(char) -> bool) -> String {
    rest.chars().take_while(|c| ok(*c)).collect()
}

fn ends_word(rest: &str, len: usize) -> bool {
    rest.chars()
        .nth(len)
        .is_none_or(|c| !is_word(c) && c != '-')
}

fn person(rest: &str) -> Option<(Mention, usize)> {
    let after = rest.strip_prefix('@')?;
    if !after.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return None;
    }
    let raw = run(after, |c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c)
    });
    // `@wyatX` is not `@wyat`.
    if after[raw.len()..].starts_with(|c: char| c.is_alphanumeric()) {
        return None;
    }
    let handle = raw.trim_end_matches(['.', '-', '_']);
    if handle.len() > 39 {
        return None;
    }
    Some((Mention::Person(handle.to_owned()), 1 + handle.len()))
}

fn task_id(rest: &str) -> Option<(Mention, usize)> {
    // `t-` for work, `e-` for projects, milestones and initiatives.
    let prefix = ["t-", "e-"].into_iter().find(|p| rest.starts_with(p))?;
    let digits = run(&rest[2..], |c| {
        c.is_ascii_digit() || ('a'..='f').contains(&c)
    });
    let len = 2 + digits.len();
    (digits.len() >= 6 && ends_word(rest, len))
        .then(|| (Mention::Task(format!("{prefix}{digits}")), len))
}

fn key(rest: &str) -> Option<(Mention, usize)> {
    let prefix = run(rest, |c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if prefix.is_empty()
        || prefix.len() > 10
        || !prefix.starts_with(|c: char| c.is_ascii_uppercase())
    {
        return None;
    }
    let after = rest[prefix.len()..].strip_prefix('-')?;
    let digits = run(after, |c| c.is_ascii_digit());
    let len = prefix.len() + 1 + digits.len();
    if digits.is_empty() || !ends_word(rest, len) {
        return None;
    }
    let number = digits.parse().ok()?;
    Some((Mention::Key { prefix, number }, len))
}

fn doc(rest: &str) -> Option<(Mention, usize)> {
    let after = rest.strip_prefix("doc:")?;
    let slug = run(after, |c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
    });
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        return None;
    }
    let len = 4 + slug.len();
    Some((Mention::Doc(slug), len))
}

/// Every live task body or title, and every live comment, that mentions
/// `target`, the task itself left out.
pub fn backlinks(board: &Board, target: &Target) -> Vec<Backlink> {
    let own = match target {
        Target::Task { id, .. } => Some(id.as_str()),
        _ => None,
    };
    let mentions = |text: &str| parse(text).iter().any(|m| target.named_by(m));
    let mut out = Vec::new();
    for (id, task) in board.tasks.iter().filter(|(_, t)| !t.removed) {
        if Some(id.as_str()) == own {
            continue;
        }
        let said = ["title", "body"]
            .iter()
            .filter_map(|f| task.value(f).and_then(|v| v.as_str()))
            .any(mentions);
        if said {
            out.push(Backlink {
                task: id.clone(),
                comment: None,
            });
        }
    }
    // Comments appended as task records (`task.comment`).
    for (id, task) in board.tasks.iter().filter(|(_, t)| !t.removed) {
        for record in task.records.iter().filter(|r| r.kind == "comment") {
            if Some(id.as_str()) != own && record.entry.as_str().is_some_and(mentions) {
                out.push(Backlink {
                    task: id.clone(),
                    comment: Some(format!("seq:{}", record.seq)),
                });
            }
        }
    }
    out
}
