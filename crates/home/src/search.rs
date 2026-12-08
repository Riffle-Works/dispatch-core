//! `task.search` and `search`: finding tasks, docs, projects and people by
//! words, ranked. Pure: the methods hand in text and get scores back.
//!
//! A key or id typed exactly wins outright. Otherwise every word must appear
//! somewhere; a word at the start of a title word counts most, then
//! anywhere in the title, then the body, then a comment. The whole query in
//! the title, or as the title, adds more.
//!
//! Owned by lane B (B2) of `docs/plans/2026-12-06-linear-parity.md`.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::query::text_of;
use crate::rules::Board;

/// What an exact key or id scores: above any words can.
pub const EXACT: u32 = 1000;

/// A query, read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms {
    /// The query as typed, lowercased and trimmed.
    pub phrase: String,
    /// Its words, each once.
    pub words: Vec<String>,
    /// The number a key names: `DIS-123`, `#123` or `123`.
    pub number: Option<u64>,
}

impl Terms {
    pub fn new(query: &str) -> Terms {
        let phrase = query.trim().to_lowercase();
        let mut words: Vec<String> = Vec::new();
        for w in phrase
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .map(|w| w.trim_matches('-'))
            .filter(|w| !w.is_empty())
        {
            if !words.iter().any(|o| o == w) {
                words.push(w.to_owned());
            }
        }
        Terms {
            number: key_number(&phrase),
            phrase,
            words,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// The number in `abc-12`, `#12` or `12`.
fn key_number(phrase: &str) -> Option<u64> {
    let digits = match phrase.rsplit_once('-') {
        Some((prefix, n)) if !prefix.is_empty() && prefix.chars().all(char::is_alphanumeric) => n,
        _ => phrase.strip_prefix('#').unwrap_or(phrase),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Where the best match was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Matched {
    Key,
    Title,
    Body,
    Comment,
}

/// A score, and where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Score {
    pub score: u32,
    pub matched: Matched,
}

/// The text of one thing to search.
#[derive(Debug, Clone, Default)]
pub struct Text<'a> {
    pub id: &'a str,
    /// The sequential number behind its key, if it has one.
    pub number: Option<u64>,
    pub title: &'a str,
    pub body: &'a str,
    /// Comments and the like: they count least.
    pub notes: Vec<String>,
}

/// How well `text` answers `terms`, or `None` when it does not.
pub fn score(terms: &Terms, text: &Text<'_>) -> Option<Score> {
    if terms.is_empty() {
        return None;
    }
    if terms.phrase == text.id.to_lowercase()
        || terms.number.is_some_and(|n| text.number == Some(n))
    {
        return Some(Score {
            score: EXACT,
            matched: Matched::Key,
        });
    }
    let title = text.title.to_lowercase();
    let body = text.body.to_lowercase();
    let notes: Vec<String> = text.notes.iter().map(|n| n.to_lowercase()).collect();
    let id = text.id.to_lowercase();
    let mut total = 0;
    let mut best = Matched::Comment;
    for word in &terms.words {
        let (points, at) = if starts_a_word(&title, word) {
            (10, Matched::Title)
        } else if title.contains(word.as_str()) || id.contains(word.as_str()) {
            (6, Matched::Title)
        } else if body.contains(word.as_str()) {
            (2, Matched::Body)
        } else if notes.iter().any(|n| n.contains(word.as_str())) {
            (1, Matched::Comment)
        } else {
            return None;
        };
        total += points;
        best = best.min(at);
    }
    if terms.words.len() > 1 && title.contains(&terms.phrase) {
        total += 15;
    }
    if title.trim() == terms.phrase {
        total += 30;
    }
    Some(Score {
        score: total,
        matched: best,
    })
}

fn starts_a_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    })
}

/// Every live task on `board` that `terms` finds, best first, ties to the
/// most recently updated. Archived tasks only when asked.
pub fn tasks(board: &Board, terms: &Terms, archived: bool) -> Vec<(String, Score)> {
    let mut hits: Vec<(String, Score, &str)> = board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed)
        .filter(|(_, t)| archived || t.value("archivedAt").is_none_or(Value::is_null))
        .filter_map(|(id, t)| {
            let text = |f: &str| t.value(f).and_then(Value::as_str).unwrap_or("");
            let found = score(
                terms,
                &Text {
                    id,
                    number: t.value("number").and_then(Value::as_u64),
                    title: text("title"),
                    body: text("body"),
                    notes: t
                        .records
                        .iter()
                        .filter(|r| r.kind == "comment")
                        .map(|r| text_of(&r.entry))
                        .collect(),
                },
            )?;
            Some((id.clone(), found, text("updated")))
        })
        .collect();
    hits.sort_by(|a, b| {
        b.1.score
            .cmp(&a.1.score)
            .then_with(|| b.2.cmp(a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    hits.into_iter().map(|(id, s, _)| (id, s)).collect()
}
