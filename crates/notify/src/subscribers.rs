//! Who follows a task (E1). The creator, the assignee, everyone who
//! commented and everyone mentioned in the task or its comments follow it
//! without asking; anyone may follow it by hand or stop following it.
//!
//! The task's `subscribers` field holds only what people chose: a key to
//! follow, or `-<key>` to stop. Everything else is read from the board, so
//! each person follows once however many ways they qualify.

use std::collections::BTreeSet;

use home::Board;
use home::comments::{self, COMMENT};
use home::mentions::{self, Mention};
use serde_json::Value;

use crate::key;

/// What the `subscribers` field holds.
pub fn chosen(board: &Board, task: &str) -> Vec<String> {
    board
        .live(task)
        .and_then(|t| t.value("subscribers"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Everyone who follows the task without asking, by key.
fn automatic(board: &Board, task: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(t) = board.live(task) else {
        return out;
    };
    let mut add = |who: &str| {
        if let Some(k) = key(board, who) {
            out.insert(k);
        }
    };
    // Who made it: the `creator` field, or else whoever wrote its first
    // fields (a task made without naming its creator).
    let made_by = t.value("creator").and_then(Value::as_str).or_else(|| {
        t.fields
            .values()
            .min_by_key(|f| f.rev)
            .map(|f| f.actor.as_str())
    });
    for who in [made_by, t.value("assignee").and_then(Value::as_str)]
        .into_iter()
        .flatten()
    {
        add(who);
    }
    let mut texts: Vec<&str> = ["title", "body"]
        .iter()
        .filter_map(|f| t.value(f).and_then(Value::as_str))
        .collect();
    for record in t.records.iter().filter(|r| r.kind == "comment") {
        add(&record.actor);
        if let Some(text) = record.entry.as_str() {
            texts.push(text);
        }
    }
    let thread: Vec<comments::Comment> = board
        .collections
        .get(COMMENT)
        .into_iter()
        .flatten()
        .filter_map(|(id, _)| comments::get(board, id))
        .filter(|c| c.task == task && !c.deleted)
        .collect();
    for c in &thread {
        add(&c.author);
        texts.push(&c.body);
    }
    for text in texts {
        for m in mentions::parse(text) {
            if let Mention::Person(handle) = m {
                add(&format!("@{handle}"));
            }
        }
    }
    out
}

/// Everyone following the task, by key, sorted.
pub fn subscribers(board: &Board, task: &str) -> Vec<String> {
    let mut all = automatic(board, task);
    for entry in chosen(board, task) {
        match entry.strip_prefix('-') {
            Some(gone) => {
                all.remove(gone);
            }
            None => {
                all.insert(entry);
            }
        }
    }
    all.into_iter().collect()
}

/// The `subscribers` field after `who` (a key) chooses to follow or not.
pub fn choose(current: &[String], who: &str, follow: bool) -> Vec<String> {
    let stop = format!("-{who}");
    let mut next: Vec<String> = current
        .iter()
        .filter(|e| **e != who && **e != stop)
        .cloned()
        .collect();
    next.push(if follow { who.to_owned() } else { stop });
    next
}
