//! `milestone.dispatch`: runs on every task of a milestone, wave by wave.
//! The tasks whose blockers are done start at once; the rest wait queued,
//! and each starts once its blockers are done (its runs landed, or a person
//! set it done), until the milestone is done or `milestone.stop`.

mod act;
mod held;
mod store;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{ContextFrom, Mode};

pub use act::{advance, dispatch, kids, stop};
pub(crate) use act::{follow, follow_all};
pub use held::approve_task;
pub use store::{Held, MIGRATIONS, held, queue, shown};

/// How each run of a dispatch starts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    pub mode: Option<Mode>,
    pub context: Option<String>,
    #[serde(default)]
    pub context_from: ContextFrom,
    /// For a dispatch the person approved through the Overseer: each task's
    /// `updated` stamp as they saw it. One that moved waits on them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<BTreeMap<String, String>>,
}

/// A child of the milestone, as a dispatch weighs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kid {
    pub id: String,
    pub key: String,
    pub title: String,
    pub wave: usize,
    pub done: bool,
    /// Every task it is blocked by is done.
    pub ready: bool,
    /// Its live run, if it has one.
    pub live: Option<String>,
    /// Its `updated` stamp: any edit moves it.
    pub updated: String,
    /// Its description.
    pub body: String,
}

/// A held task as its person is shown it: the version they approve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// Its `updated` stamp then.
    pub updated: String,
    pub title: String,
    /// Its description.
    pub body: String,
}

impl Seen {
    pub fn of(k: &Kid) -> Seen {
        Seen {
            updated: k.updated.clone(),
            title: k.title.clone(),
            body: k.body.clone(),
        }
    }
}

/// What approving a held task comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// Queue it: this stamp is the version approved.
    Queue(String),
    /// The stamp given is not the version shown: nothing is approved.
    NotShown,
    /// It changed since it was shown: it waits on its person again.
    ChangedAgain,
}

/// Approving a held task approves only the version its person was shown
/// (`seen`), named by `given` when they name one, and only while the task
/// is still that version (`now`, its stamp at the answer).
pub fn approval(seen: &Seen, given: Option<&str>, now: &str) -> Approval {
    let shown = seen.updated.as_str();
    if given.is_some_and(|g| g != shown) {
        Approval::NotShown
    } else if now != shown {
        Approval::ChangedAgain
    } else {
        Approval::Queue(shown.to_owned())
    }
}

/// What a dispatch does with a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Done,
    Skip,
    Start,
    Wait,
}

pub fn step(k: &Kid) -> Step {
    if k.done {
        Step::Done
    } else if k.live.is_some() {
        Step::Skip
    } else if k.ready {
        Step::Start
    } else {
        Step::Wait
    }
}

/// Whether a child changed since its person approved the dispatch. A
/// dispatch the person started themselves has nothing to recheck.
pub fn stale(k: &Kid, approved: Option<&BTreeMap<String, String>>) -> bool {
    approved.is_some_and(|a| a.get(&k.id) != Some(&k.updated))
}

/// The order children start in: by wave, then as listed.
pub fn order(kids: &[Kid]) -> Vec<usize> {
    let mut at: Vec<usize> = (0..kids.len()).collect();
    at.sort_by_key(|i| kids[*i].wave);
    at
}

/// The wave running: the lowest wave with a child not done, from each
/// child's `(done, wave)`.
pub fn running_wave(kids: impl IntoIterator<Item = (bool, usize)>) -> Option<usize> {
    kids.into_iter()
        .filter(|(done, _)| !done)
        .map(|(_, w)| w)
        .min()
}

/// The ids a task is blocked by.
pub fn blockers(task: &Value) -> Vec<&str> {
    task["fields"]["blockedBy"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Each child's wave, from the blockers among its siblings.
pub fn waves(kids: &[Value]) -> Vec<usize> {
    let ids: Vec<&str> = kids.iter().filter_map(|c| c["id"].as_str()).collect();
    let deps: Vec<Vec<usize>> = kids
        .iter()
        .map(|c| {
            blockers(c)
                .into_iter()
                .filter_map(|b| ids.iter().position(|id| *id == b))
                .collect()
        })
        .collect();
    crate::plan::waves(&deps)
}

/// One task in a dispatch's answer.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub key: String,
    pub title: String,
    pub wave: usize,
    /// Its run: the one started, or the live one it already had.
    pub run: Option<String>,
    /// Why it did not start, when it failed to.
    pub reason: Option<String>,
}

impl Entry {
    fn of(k: &Kid, run: Option<String>, reason: Option<String>) -> Entry {
        Entry {
            id: k.id.clone(),
            key: k.key.clone(),
            title: k.title.clone(),
            wave: k.wave,
            run,
            reason,
        }
    }
}

/// What `milestone.dispatch` did.
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Dispatched {
    pub milestone: String,
    /// Started now: wave 1.
    pub started: Vec<Entry>,
    /// Queued: each starts once its blockers are done.
    pub queued: Vec<Entry>,
    /// Left alone: each already had a live run.
    pub skipped: Vec<Entry>,
    /// Refused to start, with why.
    pub failed: Vec<Entry>,
}

/// A milestone's dispatch as `milestone.progress` shows it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// `running`, `stopped` or `done`.
    pub state: String,
    /// The wave running, as the children's `wave` counts; none once done.
    pub wave: Option<usize>,
    pub at_ms: i64,
}
