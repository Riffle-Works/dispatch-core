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

/// The line with every inline code span blanked out. Linear in the line:
/// each backtick run is matched to the next run of the same length once.
fn outside_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    // Each run of backticks: (where it starts, how long it is).
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            let n = chars[i..].iter().take_while(|c| **c == '`').count();
            runs.push((i, n));
            i += n;
        } else {
            i += 1;
        }
    }
    let mut by_len: std::collections::HashMap<usize, std::collections::VecDeque<usize>> =
        std::collections::HashMap::new();
    for (k, (_, n)) in runs.iter().enumerate() {
        by_len.entry(*n).or_default().push_back(k);
    }
    // Spans to blank: [from, to) in chars.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut after = 0;
    for (k, &(at, n)) in runs.iter().enumerate() {
        if at < after {
            continue;
        }
        let same = by_len.get_mut(&n).expect("every run is listed");
        while same.front().is_some_and(|j| *j <= k) {
            same.pop_front();
        }
        if let Some(&close) = same.front() {
            let end = runs[close].0 + n;
            spans.push((at, end));
            after = end;
        }
    }
    let mut out = String::with_capacity(line.len());
    let mut spans = spans.into_iter().peekable();
    let mut i = 0;
    while i < chars.len() {
        if let Some(&(from, to)) = spans.peek()
            && i == from
        {
            out.push(' ');
            i = to;
            spans.next();
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Mentions in plain text (code already removed).
fn words(text: &str) -> Vec<Mention> {
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    let mut skip_to = 0;
    for (at, c) in text.char_indices() {
        let before = prev.replace(c);
        if at < skip_to {
            continue;
        }
        let boundary = before.is_none_or(|b| !(is_word(b) || matches!(b, '-' | '.' | '@' | ':')));
        if !boundary {
            continue;
        }
        // A slice, not a copy: each matcher reads a bounded prefix of it.
        let rest = &text[at..];
        if let Some((m, len)) = person(rest)
            .or_else(|| task_id(rest))
            .or_else(|| key(rest))
            .or_else(|| doc(rest))
        {
            out.push(m);
            // Every token is ASCII, so its length in chars is in bytes too.
            skip_to = at + len;
        }
    }
    out
}

/// The leading run of `rest` whose chars pass `ok`, at most 64 of them.
fn run(rest: &str, ok: impl Fn(char) -> bool) -> String {
    // No token is longer; a longer run fails its word-boundary check.
    rest.chars().take(64).take_while(|c| ok(*c)).collect()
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
    // Comments in threads (the `comment` collection).
    for (id, item) in board
        .collections
        .get(crate::comments::COMMENT)
        .into_iter()
        .flatten()
        .filter(|(_, i)| !i.removed)
    {
        let Some(c) = crate::comments::get(board, id) else {
            continue;
        };
        if !c.deleted
            && Some(c.task.as_str()) != own
            && board.live(&c.task).is_some()
            && mentions(&c.body)
        {
            out.push(Backlink {
                task: c.task,
                comment: Some(id.clone()),
            });
        }
        let _ = item;
    }
    out
}
