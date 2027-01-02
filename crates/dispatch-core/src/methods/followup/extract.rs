//! Pull follow-ups out of an agent's final message: the things to do listed
//! under a heading addressed to the person, like "For you" or "You need
//! to". Pure, so it tests on strings. An agent's own next steps are not
//! the person's, and a missed item costs less than a wrong one, so what is
//! in doubt is left out.

use runner::leftover::{WEAK, heading, says_nothing};

/// The headings addressed to the person, as lowercase words.
const HEADINGS: &[&str] = &[
    "for you",
    "for you to do",
    "left for you",
    "next steps for you",
    "follow ups for you",
    "needs you",
    "you need to",
    "you need to do",
    "you ll need to",
    "you have to",
    "you must",
    "what you need to do",
    "what i need from you",
    "needed from you",
    "action needed from you",
];

/// What may come before an item's action.
const LEADS: &[&[&str]] = &[
    &["please"],
    &["you", "need", "to"],
    &["you", "ll", "need", "to"],
    &["you", "have", "to"],
    &["you", "must"],
];

/// What an item for a person opens with.
const ACTIONS: &[&str] = &[
    "accept",
    "activate",
    "add",
    "allow",
    "answer",
    "apply",
    "approve",
    "ask",
    "assign",
    "authorize",
    "buy",
    "call",
    "cancel",
    "change",
    "check",
    "choose",
    "click",
    "close",
    "configure",
    "confirm",
    "connect",
    "contact",
    "copy",
    "create",
    "decide",
    "delete",
    "deploy",
    "disable",
    "download",
    "email",
    "enable",
    "enter",
    "fill",
    "generate",
    "give",
    "grant",
    "install",
    "invite",
    "log",
    "make",
    "merge",
    "move",
    "open",
    "pay",
    "pick",
    "provide",
    "publish",
    "read",
    "register",
    "reject",
    "release",
    "remove",
    "renew",
    "replace",
    "reply",
    "request",
    "restart",
    "restore",
    "review",
    "revoke",
    "rotate",
    "run",
    "schedule",
    "send",
    "set",
    "share",
    "sign",
    "submit",
    "switch",
    "tell",
    "test",
    "try",
    "turn",
    "uninstall",
    "unlock",
    "update",
    "upgrade",
    "upload",
    "verify",
    "visit",
];

/// Words that point at the message around an item.
const ELSEWHERE: &[&str] = &["above", "below", "aforementioned"];

/// Words that, right after the action, name nothing.
const POINTERS: &[&str] = &["it", "this", "that", "these", "those", "them"];

/// The most items one message files.
const MAX_ITEMS: usize = 20;
/// The longest title; the rest of a longer item goes in the body.
pub const MAX_TITLE: usize = 200;
/// Prose lines allowed between a heading and its first item.
const LEAD_IN: usize = 2;

/// One item found in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub title: String,
    pub body: Option<String>,
}

/// Lowercase words, nothing else.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether a heading is addressed to the person.
fn for_person(text: &str) -> bool {
    HEADINGS.contains(&words(text).join(" ").as_str())
}

/// Whether an item is something to do that makes sense without the message
/// around it: it opens with an action, on something it names.
fn stands_alone(text: &str) -> bool {
    let all = words(text);
    if all.iter().any(|w| ELSEWHERE.contains(&w.as_str())) {
        return false;
    }
    let mut rest = all.as_slice();
    for lead in LEADS {
        if rest.len() >= lead.len() && rest.iter().zip(*lead).all(|(w, l)| w == l) {
            rest = &rest[lead.len()..];
            break;
        }
    }
    match rest {
        [action, on, ..] => ACTIONS.contains(&action.as_str()) && !POINTERS.contains(&on.as_str()),
        _ => false,
    }
}

/// A list item's indent and text, when `line` is one. Checked boxes give
/// `None` text: done already.
fn item(line: &str) -> Option<(usize, Option<&str>)> {
    let indent = line.len() - line.trim_start().len();
    let t = line.trim_start();
    let rest = if let Some(r) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        r
    } else {
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        t[digits..]
            .strip_prefix(". ")
            .or_else(|| t[digits..].strip_prefix(") "))?
    };
    let rest = rest.trim();
    if rest.starts_with("[x]") || rest.starts_with("[X]") {
        return Some((indent, None));
    }
    let rest = rest.strip_prefix("[ ]").unwrap_or(rest).trim();
    Some((indent, (!rest.is_empty()).then_some(rest)))
}

/// `text` cut to `max` characters, on a character boundary.
pub fn cut(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(i, _)| &text[..i])
}

fn found(text: &str) -> Found {
    if text.chars().count() <= MAX_TITLE {
        return Found {
            title: text.to_owned(),
            body: None,
        };
    }
    Found {
        title: format!("{}…", cut(text, MAX_TITLE - 1).trim_end()),
        body: Some(text.to_owned()),
    }
}

/// Every follow-up in `message`, in order, without duplicates.
pub fn extract(message: &str) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut under = false;
    let mut top: Option<usize> = None;
    let mut prose = 0;
    let mut fenced = false;
    for line in message.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if let Some(h) = heading(line)
            && item(line).is_none()
            && (h.level != WEAK || !under || for_person(h.text))
        {
            under = for_person(h.text);
            top = None;
            prose = 0;
            continue;
        }
        if !under || line.trim().is_empty() {
            continue;
        }
        match item(line) {
            Some((indent, text)) => {
                let top = *top.get_or_insert(indent);
                if indent > top {
                    continue;
                }
                if let Some(text) = text.filter(|t| stands_alone(t)) {
                    let f = found(text);
                    if !out.iter().any(|o| key(&o.title) == key(&f.title)) {
                        out.push(f);
                    }
                }
            }
            None if top.is_none() && prose < LEAD_IN && !says_nothing(line) => prose += 1,
            // An indented line continues the item above it.
            None if top.is_some() && line.starts_with([' ', '\t']) => {}
            None => under = false,
        }
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

/// What makes two titles the same follow-up: lowercase words, nothing else.
pub fn key(title: &str) -> String {
    words(title).join(" ")
}
