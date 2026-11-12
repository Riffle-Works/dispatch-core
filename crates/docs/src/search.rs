//! Searching docs: each query word scored where it appears (a title counts
//! five times, a heading three, text once), at most three hits per doc.

use schemars::JsonSchema;
use serde::Serialize;

use crate::model::{Doc, Status, cut};
use crate::sections::outline;

/// One matching section.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub doc: String,
    pub handle: String,
    pub title: String,
    pub anchor: String,
    pub heading: String,
    pub snippet: String,
    pub score: u32,
}

/// The lowercase words of a query.
pub fn words(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
    {
        if !out.iter().any(|o| o == w) {
            out.push(w.to_owned());
        }
    }
    out
}

fn count(text: &str, word: &str) -> u32 {
    u32::try_from(text.to_lowercase().matches(word).count()).unwrap_or(u32::MAX)
}

/// The best hits for `query` among `docs`, best first. Archived docs only
/// when asked.
pub fn search<'a>(
    docs: impl Iterator<Item = &'a Doc>,
    query: &str,
    archived: bool,
    limit: usize,
) -> Vec<Hit> {
    let terms = words(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for doc in docs.filter(|d| archived || d.status != Status::Archived) {
        let head = doc.head();
        let title_score: u32 = terms.iter().map(|t| 5 * count(&head.title, t)).sum();
        let mut found: Vec<Hit> = Vec::new();
        for s in outline(&head.body) {
            let text = &head.body[s.body_start..s.end];
            let score: u32 = title_score
                + terms
                    .iter()
                    .map(|t| 3 * count(&s.heading, t) + count(text, t))
                    .sum::<u32>();
            let matched = terms
                .iter()
                .all(|t| count(&head.title, t) + count(&s.heading, t) + count(text, t) > 0);
            if score == 0 || !matched {
                continue;
            }
            let lower = text.to_lowercase();
            let at = terms
                .iter()
                .filter_map(|t| lower.find(t.as_str()))
                .min()
                .unwrap_or(0);
            let mut start = at.saturating_sub(40);
            while !text.is_char_boundary(start) {
                start -= 1;
            }
            let snippet = cut(&text[start..], 160).replace('\n', " ");
            found.push(Hit {
                doc: doc.id.clone(),
                handle: doc.handle(),
                title: head.title.clone(),
                anchor: s.anchor.clone(),
                heading: s.heading.clone(),
                snippet: snippet.trim().to_owned(),
                score,
            });
        }
        found.sort_by_key(|h| std::cmp::Reverse(h.score));
        hits.extend(found.into_iter().take(3));
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.doc.cmp(&b.doc)));
    hits.truncate(limit);
    hits
}
