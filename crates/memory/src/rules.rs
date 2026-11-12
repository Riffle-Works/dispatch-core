//! The rules that decide every change to memory.
//!
//! A person writes team memory directly. Anyone else (a run, an agent)
//! proposes, and the proposal is not memory until a person approves it.
//! Personal memory is written directly by its owner and the owner's runs.
//! Pure: a shelf, a stamp and one op in; the shelf changed and an answer out.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};

use crate::model::{Entry, Kind, Scope};

/// A rejected lesson cannot be proposed again for 30 days.
pub const REJECTION_HOLD_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Whether an actor is a person, who may decide.
pub fn is_person(actor: &str) -> bool {
    actor.starts_with("human:")
}

/// Every entry and proposal of one line (or of this machine).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Shelf {
    pub entries: BTreeMap<String, Entry>,
    pub proposals: BTreeMap<String, Proposal>,
}

impl Shelf {
    /// An entry by id or handle (`#ABCD1234`, any case).
    pub fn resolve(&self, reference: &str) -> Option<&Entry> {
        let r = reference.trim();
        if let Some(e) = self.entries.get(r) {
            return Some(e);
        }
        let wanted = r.to_uppercase();
        self.entries.values().find(|e| e.handle == wanted)
    }
}

/// The content of a new entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewEntry {
    pub scope: Scope,
    pub kind: Kind,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub applies_to: Vec<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    /// An entry this one replaces.
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Add,
    Supersede,
    Retire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProposalState {
    Open,
    Approved,
    Rejected,
}

/// A change to team memory waiting for a person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    /// `mp-` and sixteen hex digits.
    pub id: String,
    pub action: Action,
    /// The entry a supersede or retire is about.
    pub target: Option<String>,
    /// None for a retire.
    pub content: Option<NewEntry>,
    pub reason: Option<String>,
    pub author: String,
    pub hash: Option<String>,
    pub state: ProposalState,
    pub decided_by: Option<String>,
    pub decision: Option<String>,
    /// The entry an approval made.
    pub result: Option<String>,
    pub created_ms: i64,
    pub decided_ms: Option<i64>,
}

/// One change, as the log stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    Save(NewEntry),
    /// Forget an entry.
    Retire {
        entry: String,
        reason: String,
    },
    Decide {
        proposal: String,
        approve: bool,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Written straight to memory.
    Active,
    /// Waiting for a person.
    Proposed,
    Retired,
    Approved,
    Rejected,
}

/// The answer to an op.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ack {
    Done {
        outcome: Outcome,
        entry: Option<String>,
        proposal: Option<String>,
    },
    Refused {
        /// `not-found`, `invalid`, `forbidden` or `conflict`.
        why: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Entry { id: String },
    Proposal { id: String },
}

pub(crate) fn refuse(why: &str, message: impl Into<String>) -> Ack {
    Ack::Refused {
        why: why.to_owned(),
        message: message.into(),
    }
}

pub(crate) fn done(outcome: Outcome, entry: Option<String>, proposal: Option<String>) -> Ack {
    Ack::Done {
        outcome,
        entry,
        proposal,
    }
}

/// An id drawn from the command's id, so every replay mints the same one.
pub(crate) fn mint(prefix: &str, cid: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cid.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{prefix}-{hash:016x}")
}

/// Apply one op.
pub fn apply(shelf: &mut Shelf, stamp: &Stamp, op: &Op) -> (Ack, Vec<Event>) {
    let mut events = Vec::new();
    let ack = match op {
        Op::Save(new) => crate::decide::save(shelf, stamp, new, &mut events),
        Op::Retire { entry, reason } => {
            crate::decide::retire(shelf, stamp, entry, reason, &mut events)
        }
        Op::Decide {
            proposal,
            approve,
            reason,
        } => crate::decide::decide(
            shelf,
            stamp,
            proposal,
            *approve,
            reason.as_deref(),
            &mut events,
        ),
    };
    (ack, events)
}
