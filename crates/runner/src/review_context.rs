//! What a reviewer is given beyond the task and the diff, decided from
//! values: which accepted docs and memory entries look like past decisions
//! on this work, and which other runs and tasks touch the same paths. The
//! IO that reads them is `review_gather`.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::model::Run;

/// How many past decisions a review prompt carries.
pub const MAX_DECISIONS: usize = 6;
/// How much of one decision's text it carries.
pub const DECISION_CHARS: usize = 1500;
/// How many overlapping pieces of work it lists.
pub const MAX_OVERLAPS: usize = 8;
/// The least score a doc or memory entry needs to count as relevant.
const MIN_SCORE: u32 = 3;

/// Words too common to say what a task is about.
const COMMON: &[&str] = &[
    "about", "after", "also", "and", "because", "been", "before", "being", "both", "does", "done",
    "each", "every", "from", "have", "into", "just", "like", "make", "more", "most", "must",
    "never", "only", "other", "over", "same", "should", "some", "than", "that", "their", "them",
    "then", "there", "these", "they", "this", "those", "through", "under", "what", "when", "where",
    "which", "while", "will", "with", "without", "would", "your", "task", "tasks", "files", "file",
    "test", "tests", "code", "src", "crates", "true", "false", "none",
];

/// A past decision the diff should honor: an accepted doc or a memory
/// entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What a finding cites: `doc:<handle>` or `memory:<#handle>`.
    pub source: String,
    pub title: String,
    /// Its text, cut short; empty when only the title is known.
    pub text: String,
}

/// Other work that touches the same paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    /// What a finding cites: `run:<id>` or `task:<id>`.
    pub source: String,
    /// Which paths, and whose.
    pub why: String,
}

/// A candidate for a past decision, before it is ranked.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub decision: Decision,
    /// It names this task outright (a memory entry's `appliesTo`).
    pub pinned: bool,
}

/// The words that say what the work is about: the task's title and body,
/// and the parts of the paths it changed.
pub fn keywords(title: &str, body: &str, changed: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |text: &str| {
        for w in text
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4 && !COMMON.contains(w))
        {
            out.insert(w.to_owned());
        }
    };
    add(title);
    add(body);
    for path in changed {
        add(path);
    }
    out
}

fn score(words: &BTreeSet<String>, d: &Decision) -> u32 {
    let title = d.title.to_lowercase();
    let text = d.text.to_lowercase();
    words
        .iter()
        .map(|w| {
            let in_title = u32::from(title.contains(w.as_str()));
            let in_text = u32::from(text.contains(w.as_str()));
            3 * in_title + in_text
        })
        .sum()
}

/// The candidates that look relevant to `words`, best first: those that
/// name the task, then by how many of its words they hold.
pub fn relevant(words: &BTreeSet<String>, candidates: Vec<Candidate>) -> Vec<Decision> {
    let mut scored: Vec<(bool, u32, Decision)> = candidates
        .into_iter()
        .map(|c| {
            let s = score(words, &c.decision);
            (c.pinned, s, c.decision)
        })
        .filter(|(pinned, s, _)| *pinned || *s >= MIN_SCORE)
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then(a.2.source.cmp(&b.2.source))
    });
    scored
        .into_iter()
        .take(MAX_DECISIONS)
        .map(|(_, _, d)| d)
        .collect()
}

/// Live runs of the same project, other than `run`, whose declared or
/// recorded writes touch a path `run` changed.
pub fn overlapping_runs(run: &Run, changed: &[String], others: &[Run]) -> Vec<Overlap> {
    others
        .iter()
        .filter(|o| o.id != run.id && o.project == run.project && !o.state.is_over())
        .filter_map(|o| {
            let paths = home::paths::overlapping(changed, &o.writes);
            (!paths.is_empty()).then(|| Overlap {
                source: format!("run:{}", o.id),
                why: format!(
                    "run {} on task {} (live) writes {}",
                    o.id,
                    o.task,
                    paths.join(", ")
                ),
            })
        })
        .collect()
}

/// The other tasks that collide with `task`, from the items of
/// `overseer.collisions`: those it claims paths of, and those whose claim
/// writes paths it declares.
pub fn colliding(task: &str, items: &[Value]) -> Vec<Overlap> {
    items
        .iter()
        .filter_map(|i| {
            let declares = i["task"].as_str()?;
            let claims = i["claimedBy"].as_str()?;
            let why = i["why"].as_str().unwrap_or_default();
            if claims == task {
                let title = i["title"].as_str().unwrap_or_default();
                Some(Overlap {
                    source: format!("task:{declares}"),
                    why: format!("task {declares} \"{title}\" {why}"),
                })
            } else if declares == task {
                Some(Overlap {
                    source: format!("task:{claims}"),
                    why: format!("this task {why}"),
                })
            } else {
                None
            }
        })
        .collect()
}

/// Every overlap once, by source, at most [`MAX_OVERLAPS`].
pub fn dedupe(overlaps: Vec<Overlap>) -> Vec<Overlap> {
    let mut seen = BTreeSet::new();
    overlaps
        .into_iter()
        .filter(|o| seen.insert(o.source.clone()))
        .take(MAX_OVERLAPS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(source: &str, title: &str, text: &str, pinned: bool) -> Candidate {
        Candidate {
            decision: Decision {
                source: source.into(),
                title: title.into(),
                text: text.into(),
            },
            pinned,
        }
    }

    #[test]
    fn keywords_skip_short_and_common_words() {
        let w = keywords(
            "Add token expiry",
            "Tokens must expire.",
            &["src/auth/token.rs".into()],
        );
        assert!(w.contains("token") && w.contains("expiry") && w.contains("auth"));
        assert!(!w.contains("add") && !w.contains("must") && !w.contains("src"));
    }

    #[test]
    fn relevant_decisions_rank_by_their_words_and_a_pinned_one_comes_first() {
        let words = keywords("Token expiry", "", &["src/auth/token.rs".into()]);
        let got = relevant(
            &words,
            vec![
                cand("doc:style", "Style guide", "Use tabs.", false),
                cand(
                    "doc:auth",
                    "Auth tokens",
                    "Tokens expire after an hour.",
                    false,
                ),
                cand("memory:#PINNED01", "Deploy on Fridays", "", true),
            ],
        );
        let sources: Vec<&str> = got.iter().map(|d| d.source.as_str()).collect();
        assert_eq!(sources, ["memory:#PINNED01", "doc:auth"]);
    }
}
