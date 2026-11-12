//! Which entries a run sees first. A strict order, not a weighted score
//! (the old daemon's `rank.ts`): pinned, then kind, then how specific the
//! entry is to the task, then relevance, trust, recent use and id.

use std::cmp::Ordering;

use crate::model::{Entry, Scope, Status};

/// The task a prompt is for.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub task: Option<String>,
    pub milestone: Option<String>,
    pub project: Option<String>,
}

/// An entry with what ranking learned about it.
#[derive(Debug, Clone)]
pub struct Ranked<'a> {
    pub entry: &'a Entry,
    /// Some query word appears in it.
    pub matched: bool,
    /// Lower is a better match (like bm25).
    pub score: i64,
    /// When it was last used: updated, or recalled into a prompt.
    pub last_use: i64,
}

/// Fixed English stopwords; terms are for ranking, never exact recall.
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "into", "onto", "when", "then", "than",
    "have", "has", "had", "are", "was", "were", "will", "would", "should", "could", "can", "not",
    "but", "all", "any", "each", "only", "also", "its", "our", "your", "their", "there", "here",
    "what", "which", "who", "how", "why", "use", "using", "used", "via", "per", "out", "off",
    "one", "two", "too", "very", "more", "most", "some", "such", "these", "those", "them", "they",
    "she", "him", "her", "his", "you", "yet", "just", "over", "under", "about", "after", "before",
];

/// Lowercase words of three or more characters, no stopwords, first-seen
/// order, at most `max`.
pub fn query_terms(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
    {
        if word.chars().count() < 3 || STOPWORDS.contains(&word) || out.iter().any(|w| w == word) {
            continue;
        }
        out.push(word.to_owned());
        if out.len() == max {
            break;
        }
    }
    out
}

/// The words a task is ranked by: its title, the parts of the paths it
/// writes, and the first 1,000 bytes of its body.
pub fn relevance_terms(title: &str, body: &str, writes: &[String]) -> Vec<String> {
    let mut end = body.len().min(1000);
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    let segments: Vec<&str> = writes.iter().flat_map(|w| w.split('/')).collect();
    query_terms(
        &format!("{title} {} {}", segments.join(" "), &body[..end]),
        32,
    )
}

/// How well an entry matches the words: each hit in the title counts
/// twice, in the body once. `(matched, score)`, lower scores first.
pub fn score(entry: &Entry, terms: &[String]) -> (bool, i64) {
    let (title, body) = (entry.title.to_lowercase(), entry.body.to_lowercase());
    let hits: usize = terms
        .iter()
        .map(|t| 2 * title.matches(t.as_str()).count() + body.matches(t.as_str()).count())
        .sum();
    let hits = i64::try_from(hits).unwrap_or(i64::MAX);
    (hits > 0, -hits)
}

/// Whether an entry applies to this context at all.
pub fn reaches(entry: &Entry, ctx: &Context) -> bool {
    if entry.scope == Scope::Personal {
        return entry.project.is_none() || entry.project == ctx.project;
    }
    let Some(task) = &ctx.task else {
        return true;
    };
    let under = entry
        .milestone
        .as_ref()
        .is_none_or(|m| Some(m) == ctx.milestone.as_ref() || m == task);
    under && (entry.applies_to.is_empty() || entry.applies_to.contains(task))
}

/// 3 for an entry naming the task, 2 for one under its milestone, else 1.
pub fn specificity(entry: &Entry, ctx: &Context) -> u8 {
    match &ctx.task {
        Some(t) if entry.applies_to.contains(t) => 3,
        Some(t)
            if entry
                .milestone
                .as_ref()
                .is_some_and(|m| Some(m) == ctx.milestone.as_ref() || m == t) =>
        {
            2
        }
        _ => 1,
    }
}

/// The order: the first key that differs decides.
pub fn compare(a: &Ranked<'_>, b: &Ranked<'_>, ctx: &Context) -> Ordering {
    let (x, y) = (a.entry, b.entry);
    y.pinned
        .cmp(&x.pinned)
        .then(y.kind.class().cmp(&x.kind.class()))
        .then(specificity(y, ctx).cmp(&specificity(x, ctx)))
        .then(b.matched.cmp(&a.matched))
        .then(if a.matched && b.matched {
            a.score.cmp(&b.score)
        } else {
            Ordering::Equal
        })
        .then(y.trust.order().cmp(&x.trust.order()))
        .then(b.last_use.cmp(&a.last_use))
        .then(x.id.cmp(&y.id))
}

/// The active entries that reach `ctx`, best first.
pub fn rank<'a>(
    entries: impl Iterator<Item = (&'a Entry, i64)>,
    ctx: &Context,
    terms: &[String],
) -> Vec<Ranked<'a>> {
    let mut out: Vec<Ranked<'a>> = entries
        .filter(|(e, _)| e.status == Status::Active && reaches(e, ctx))
        .map(|(entry, last_use)| {
            let (matched, score) = score(entry, terms);
            Ranked {
                entry,
                matched,
                score,
                last_use,
            }
        })
        .collect();
    out.sort_by(|a, b| compare(a, b, ctx));
    out
}
