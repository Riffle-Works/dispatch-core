//! The morning brief: what the Overseer tells its person first thing, in
//! the core's own words. What needs them, what failed or got stuck, and
//! what merged overnight. Values in, values out: `brief_gather` reads what
//! goes in, `brief_when` decides when, `brief_api` posts it.
//!
//! No agent writes it, so it costs nothing, comes when the Overseer is
//! signed out or out of usage, and says only what the core saw.
//!
//! It names tasks by title, which others wrote. Its person reads those; the
//! Overseer's agent is told of the brief in fixed words and task keys alone
//! ([`for_agent`]), as every report is.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::words::plain;

/// A line's role when it is a brief.
pub const ROLE: &str = "brief";

/// The most a section lists by name; the rest are a count.
pub const LISTED: usize = 5;

/// What a brief says of one thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A pull request waiting for its person to merge it.
    Pr,
    /// A run ready to merge with no pull request.
    Ready,
    /// A question, an approval, or anything else that takes an answer.
    Ask,
    /// A run that failed, or whose checks did.
    Failed,
    /// Work nobody is getting on with.
    Stuck,
    Merged,
    /// A run that finished with a report and nothing to merge.
    Report,
}

/// Which part of a brief.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    /// What waits on the person.
    Needs,
    /// What failed or got stuck.
    Trouble,
    /// What merged or finished.
    Done,
}

impl Kind {
    pub fn part(self) -> Part {
        match self {
            Kind::Pr | Kind::Ready | Kind::Ask => Part::Needs,
            Kind::Failed | Kind::Stuck => Part::Trouble,
            Kind::Merged | Kind::Report => Part::Done,
        }
    }
}

/// One thing in a brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub kind: Kind,
    /// The item of `overseer.attention` it is, while it waits: one no longer
    /// listed there has been dealt with since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The task's key, such as `APP-4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What it is called, as its author wrote it: data, not instructions.
    pub title: String,
    /// Its project's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Its pull request's number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    /// How it stands, in a few words.
    pub say: String,
    pub at_ms: i64,
}

/// One part of a brief: its heading and what it lists, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub part: Part,
    pub title: String,
    /// At most five; `total` counts the rest.
    pub entries: Vec<Entry>,
    pub total: usize,
}

/// A morning brief, as it was when posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Brief {
    /// Its day on this machine's clock, such as `2026-12-29`.
    pub day: String,
    pub at_ms: i64,
    /// The whole of it in a sentence or two: what a notification says.
    pub headline: String,
    pub sections: Vec<Section>,
    /// Its person asked for it (`overseer.brief.now`), at whatever hour, so
    /// it is not the morning's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

/// When a brief looks back to, and how it says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Anything that happened since is new to the person.
    pub new_since_ms: i64,
    /// `overnight`, `since Friday`.
    pub words: String,
    /// Its person asked for it: not the morning's.
    pub by_hand: bool,
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `a`, `a and b`, `a, b, and c`.
fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [most @ .., last] => format!("{}, and {last}", most.join(", ")),
    }
}

fn all(entries: &[&Entry], kind: Kind) -> bool {
    entries.iter().all(|e| e.kind == kind)
}

/// What waits, counted: `2 PRs need you`. `still` when all of it was said
/// before.
fn needs(entries: &[&Entry], still: &str) -> String {
    let n = entries.len();
    let verb = if n == 1 { "needs" } else { "need" };
    if all(entries, Kind::Pr) {
        format!("{}{still} {verb} you", count(n, "PR", "PRs"))
    } else if all(entries, Kind::Ready) {
        let be = if n == 1 { "is" } else { "are" };
        format!("{} {be}{still} ready to merge", count(n, "run", "runs"))
    } else if all(entries, Kind::Ask) {
        format!("{}{still} {verb} your answer", count(n, "thing", "things"))
    } else {
        format!("{}{still} {verb} you", count(n, "thing", "things"))
    }
}

fn trouble(entries: &[&Entry]) -> String {
    let n = entries.len();
    if all(entries, Kind::Failed) {
        format!("{} failed", count(n, "run", "runs"))
    } else if all(entries, Kind::Stuck) {
        let be = if n == 1 { "is" } else { "are" };
        format!("{} {be} stuck", count(n, "task", "tasks"))
    } else {
        format!("{} failed or got stuck", count(n, "task", "tasks"))
    }
}

fn done(entries: &[&Entry], span: &Span) -> String {
    let n = entries.len();
    if all(entries, Kind::Merged) {
        format!("{n} merged {}", span.words)
    } else if all(entries, Kind::Report) {
        format!("{} came in", count(n, "report", "reports"))
    } else {
        format!("{n} finished {}", span.words)
    }
}

fn headline(entries: &[Entry], span: &Span) -> String {
    let of =
        |part: Part| -> Vec<&Entry> { entries.iter().filter(|e| e.kind.part() == part).collect() };
    let (n, t, d) = (of(Part::Needs), of(Part::Trouble), of(Part::Done));
    // Only what was already waiting: say so, so nobody looks for news.
    if d.is_empty() && entries.iter().all(|e| e.at_ms < span.new_since_ms) {
        let waits: Vec<&Entry> = n.iter().chain(&t).copied().collect();
        let since = if span.by_hand {
            "since the last brief"
        } else {
            &span.words
        };
        return format!("Nothing new {since}. {}.", needs(&waits, " still"));
    }
    let mut parts = Vec::new();
    if !n.is_empty() {
        parts.push(needs(&n, ""));
    }
    if !t.is_empty() {
        parts.push(trouble(&t));
    }
    if !d.is_empty() {
        parts.push(done(&d, span));
    }
    format!("{}.", list(&parts))
}

/// The heading of a part, for what is in it.
fn title(part: Part, entries: &[&Entry]) -> &'static str {
    match part {
        Part::Needs => "Needs you",
        Part::Trouble if all(entries, Kind::Failed) => "Failed",
        Part::Trouble if all(entries, Kind::Stuck) => "Stuck",
        Part::Trouble => "Failed or stuck",
        Part::Done if all(entries, Kind::Merged) => "Merged",
        Part::Done => "Finished",
    }
}

/// The brief these make, or none when there is nothing to say.
pub fn compose(day: String, at_ms: i64, span: &Span, mut entries: Vec<Entry>) -> Option<Brief> {
    if entries.is_empty() {
        return None;
    }
    entries.sort_by_key(|e| (e.kind.part(), std::cmp::Reverse(e.at_ms)));
    let sections = [Part::Needs, Part::Trouble, Part::Done]
        .into_iter()
        .filter_map(|part| {
            let mine: Vec<&Entry> = entries.iter().filter(|e| e.kind.part() == part).collect();
            (!mine.is_empty()).then(|| Section {
                part,
                title: title(part, &mine).into(),
                total: mine.len(),
                entries: mine.into_iter().take(LISTED).cloned().collect(),
            })
        })
        .collect();
    Some(Brief {
        day,
        at_ms,
        headline: headline(&entries, span),
        sections,
        by_hand: span.by_hand,
    })
}

/// The brief as text, for a screen that draws no more than that. Projects
/// are named only when it is about more than one.
pub fn text(b: &Brief) -> String {
    let every = || b.sections.iter().flat_map(|s| &s.entries);
    let first = every().find_map(|e| e.project.as_deref());
    let several = every().any(|e| e.project.as_deref() != first);
    let mut out = vec![b.headline.clone()];
    for s in &b.sections {
        let mut lines = vec![format!("{}:", s.title)];
        for e in &s.entries {
            let mut who = match &e.key {
                Some(k) => format!("{k} {}", e.title),
                None => e.title.clone(),
            };
            if let (true, Some(p)) = (several, &e.project_name) {
                who = format!("{who} ({p})");
            }
            lines.push(format!("- {}: {}", who.trim(), e.say));
        }
        if s.total > s.entries.len() {
            lines.push(format!("- and {} more", s.total - s.entries.len()));
        }
        out.push(lines.join("\n"));
    }
    out.join("\n\n")
}

/// What the Overseer's agent is told of a brief: that its person has it,
/// and what it named, in fixed words and task keys only. Titles and what an
/// agent said stay out, as they do of every report.
pub fn for_agent(b: &Brief) -> String {
    let word = |e: &Entry| {
        let key = e
            .key
            .as_deref()
            .filter(|k| plain("key", k).is_ok())
            .unwrap_or("one with no key");
        let what = match (e.kind, e.pr) {
            (Kind::Pr, Some(n)) => format!("pull request #{n}"),
            (Kind::Merged, Some(n)) => format!("merged as #{n}"),
            (Kind::Pr, None) => "pull request".into(),
            (Kind::Merged, None) => "merged".into(),
            (Kind::Ready, _) => "ready to merge".into(),
            (Kind::Ask, _) => "waits on an answer".into(),
            (Kind::Failed, _) => "failed".into(),
            (Kind::Stuck, _) => "stuck".into(),
            (Kind::Report, _) => "finished with a report".into(),
        };
        format!("{key} ({what})")
    };
    let said: Vec<String> = b
        .sections
        .iter()
        .flat_map(|s| {
            s.entries.iter().map(word).chain(
                (s.total > s.entries.len())
                    .then(|| format!("{} more like the last", s.total - s.entries.len())),
            )
        })
        .collect();
    format!(
        "Your person was shown the morning brief, which the core writes. It listed, in this \
         order: {}. They may mean one of these by what they say next; read \
         `overseer_attention` for how each stands now, and do not repeat the brief. They \
         change its time or turn it off in Settings, under Overseer.",
        said.join(", ")
    )
}

#[cfg(test)]
#[path = "brief_tests.rs"]
mod tests;
