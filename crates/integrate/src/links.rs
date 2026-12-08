//! Pull requests and commits linked to tasks by key (`DIS-123`), and the
//! status each pull request event moves its tasks to.
//!
//! All of it takes values: which keys a branch, title, body or commit
//! message names and with which word (`keys_in`, `mentions`), the state a
//! pull request is in (`state_of`), what a project's config asks for
//! (`Automation`) and whether an event moves a task (`status_change`).
//! The sync pass reads GitHub and writes the board around them.

use home::model::StatusModel;
use serde_json::{Value, json};

use crate::pr::PullRequest;

/// Most digits a task number is read with; longer runs are not keys.
const MAX_DIGITS: usize = 9;

/// What a mention asks of the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Word {
    /// Only link it (`refs`, `part of`, `related to`).
    Refs,
    /// Link it and close it when the change lands (`fixes`, `closes`).
    Closes,
}

/// One task a pull request or commit names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mention {
    pub number: u64,
    pub word: Word,
}

const CLOSING: &[&str] = &[
    "close",
    "closes",
    "closed",
    "closing",
    "fix",
    "fixes",
    "fixed",
    "fixing",
    "resolve",
    "resolves",
    "resolved",
    "resolving",
    "complete",
    "completes",
    "completed",
    "completing",
];
const REFS: &[&str] = &["ref", "refs", "references", "towards"];
/// The first words of two-word references (`part of`, `related to`,
/// `contributes to`).
const REFS_FIRST: &[(&str, &str)] = &[("part", "of"), ("related", "to"), ("contributes", "to")];
/// Words that keep the last magic word going: `Fixes DIS-1 and DIS-2`.
const JOINERS: &[&str] = &["and", "&", ","];

/// The number of the `key-N` that starts `text`, when it is one: the key
/// in any case, a dash, then digits not followed by a letter or digit.
fn key_at(text: &str, key: &str) -> Option<u64> {
    let head = text.get(..key.len())?;
    if !head.eq_ignore_ascii_case(key) {
        return None;
    }
    let rest = text[key.len()..].strip_prefix('-')?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > MAX_DIGITS {
        return None;
    }
    if rest[digits..]
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    rest[..digits].parse().ok().filter(|n| *n > 0)
}

/// Every task number of project `key` that `text` names, in order and once
/// each. `DIS-12`, `dis-12` and the `dis-12` in a branch `wyat/dis-12-fix`
/// all count; `XDIS-12` and `DIS-12a` do not.
pub fn keys_in(text: &str, key: &str) -> Vec<u64> {
    let mut out = Vec::new();
    if key.is_empty() {
        return out;
    }
    let mut prev: Option<char> = None;
    for (i, c) in text.char_indices() {
        if !prev.is_some_and(char::is_alphanumeric)
            && let Some(n) = key_at(&text[i..], key)
            && !out.contains(&n)
        {
            out.push(n);
        }
        prev = Some(c);
    }
    out
}

/// The keys `text` names after a magic word, each with that word. A key
/// with no word before it is left out: prose that only mentions a task
/// does not link to it.
pub fn worded(text: &str, key: &str) -> Vec<Mention> {
    let words: Vec<String> = text
        .split_whitespace()
        .flat_map(|w| {
            // A comma is a joiner of its own: `DIS-1, DIS-2`.
            let comma = w.ends_with(',');
            let bare = w
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '&')
                .to_ascii_lowercase();
            std::iter::once(bare).chain(comma.then(|| ",".to_owned()))
        })
        .filter(|w| !w.is_empty())
        .collect();
    let mut out: Vec<Mention> = Vec::new();
    let mut current: Option<Word> = None;
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        let next = words.get(i + 1).map(String::as_str);
        if CLOSING.contains(&w) {
            current = Some(Word::Closes);
        } else if REFS.contains(&w) {
            current = Some(Word::Refs);
        } else if REFS_FIRST.iter().any(|(a, b)| *a == w && next == Some(*b)) {
            current = Some(Word::Refs);
            i += 1;
        } else if let Some(number) =
            key_at(w, key).filter(|_| w.len() <= key.len() + 1 + MAX_DIGITS)
        {
            if let Some(word) = current {
                add(&mut out, Mention { number, word });
            }
        } else if !JOINERS.contains(&w) {
            current = None;
        }
        i += 1;
    }
    out
}

/// Keep one mention per task, the strongest word winning.
fn add(out: &mut Vec<Mention>, m: Mention) {
    match out.iter_mut().find(|o| o.number == m.number) {
        Some(o) => o.word = o.word.max(m.word),
        None => out.push(m),
    }
}

/// Every task of project `key` a pull request names. Its branch and title
/// link with `Closes` (the change is the task's own) unless the title says
/// `refs`; its body links only after a magic word.
pub fn mentions(pr: &PullRequest, key: &str) -> Vec<Mention> {
    let mut out = Vec::new();
    let titled = worded(&pr.title, key);
    for number in keys_in(&pr.head, key)
        .into_iter()
        .chain(keys_in(&pr.title, key))
    {
        let word = titled
            .iter()
            .find(|m| m.number == number)
            .map_or(Word::Closes, |m| m.word);
        add(&mut out, Mention { number, word });
    }
    for m in worded(&pr.body, key) {
        add(&mut out, m);
    }
    out
}

/// Whether a pull request may link to and move tasks: one by the
/// repository's owner, a member or a collaborator, or one someone with
/// the right to merge has merged. Anyone may open a pull request from a
/// fork, so its words alone never move a task.
pub fn trusted(pr: &PullRequest) -> bool {
    pr.merged || matches!(pr.association.as_str(), "OWNER" | "MEMBER" | "COLLABORATOR")
}

/// Where a pull request stands: `merged`, `closed`, `draft`, `review`
/// (someone is asked to review it) or `open`.
pub fn state_of(pr: &PullRequest) -> &'static str {
    if pr.merged {
        "merged"
    } else if pr.state == "closed" {
        "closed"
    } else if pr.draft {
        "draft"
    } else if pr.reviewers.is_empty() {
        "open"
    } else {
        "review"
    }
}

/// What the task's `pullRequest` field holds for a linked pull request:
/// enough to show it, and its state, so the next pass sees what changed.
pub fn mirror(pr: &PullRequest, checks: Option<&str>) -> Value {
    json!({
        "number": pr.number,
        "url": pr.url,
        "title": pr.title,
        "state": state_of(pr),
        "checks": checks,
        "reviewers": pr.reviewers,
        "author": pr.author,
        "head": pr.head,
        // Its title and branch are whatever its author wrote.
        "untrusted": true,
    })
}

/// The status each pull request state moves a linked task to, from the
/// project's `githubAutomation` config; `None` for a state that moves
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Automation {
    pub draft: Option<String>,
    pub open: Option<String>,
    pub review: Option<String>,
    pub merged: Option<String>,
    pub closed: Option<String>,
}

impl Automation {
    /// From `githubAutomation` in `.dispatch/config.yml`. Unset, a draft or
    /// open pull request moves its tasks to the started status, one asking
    /// for review to the review status and a merge closes them; `false`
    /// turns it off; a map sets each state, and an empty or `null` value
    /// moves nothing on that state. A status the project lacks moves
    /// nothing.
    pub fn from_config(config: &Value, model: &StatusModel) -> Automation {
        let known = |s: &str| model.has(s).then(|| s.to_owned());
        let defaults = Automation {
            draft: known(&model.roles.dispatched),
            open: known(&model.roles.dispatched),
            review: known(&model.roles.review),
            merged: known(model.completed()),
            closed: None,
        };
        match config.get("githubAutomation") {
            None | Some(Value::Null | Value::Bool(true)) => defaults,
            Some(Value::Object(map)) => {
                let pick = |name: &str, fallback: Option<String>| match map.get(name) {
                    None => fallback,
                    Some(v) => v.as_str().and_then(known),
                };
                Automation {
                    draft: pick("draft", defaults.draft.clone()),
                    open: pick("open", defaults.open.clone()),
                    review: pick("review", defaults.review.clone()),
                    merged: pick("merged", defaults.merged.clone()),
                    closed: pick("closed", None),
                }
            }
            Some(_) => Automation::default(),
        }
    }

    fn status_for(&self, state: &str) -> Option<&str> {
        match state {
            "draft" => self.draft.as_deref(),
            "open" => self.open.as_deref(),
            "review" => self.review.as_deref(),
            "merged" => self.merged.as_deref(),
            "closed" => self.closed.as_deref(),
            _ => None,
        }
    }
}

/// The status a pull request event moves a task to, if any.
///
/// `state` is the pull request's state now and `last` the one the task's
/// mirror held: only a change of state is an event, so a person who moves
/// the task afterwards is not overruled on the next pass. A `refs` mention
/// moves nothing. A task is only moved forward along the project's
/// statuses, never back, and a closed task never reopens.
pub fn status_change(
    state: &str,
    last: Option<&str>,
    word: Word,
    current: &str,
    automation: &Automation,
    model: &StatusModel,
) -> Option<String> {
    if word == Word::Refs || last == Some(state) || model.is_done(current) {
        return None;
    }
    let target = automation.status_for(state)?;
    let at = |s: &str| model.statuses.iter().position(|x| x.name == s);
    let forward = match (at(current), at(target)) {
        (Some(c), Some(t)) => t > c,
        (None, Some(_)) => true,
        _ => false,
    };
    forward.then(|| target.to_owned())
}

#[cfg(test)]
mod tests;
