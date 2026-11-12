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

use crate::model::{Entry, Kind, Reason, Scope, Status, Trust, content_hash, handle};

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

fn refuse(why: &str, message: impl Into<String>) -> Ack {
    Ack::Refused {
        why: why.to_owned(),
        message: message.into(),
    }
}

fn done(outcome: Outcome, entry: Option<String>, proposal: Option<String>) -> Ack {
    Ack::Done {
        outcome,
        entry,
        proposal,
    }
}

/// An id drawn from the command's id, so every replay mints the same one.
fn mint(prefix: &str, cid: &str) -> String {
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
        Op::Save(new) => save(shelf, stamp, new, &mut events),
        Op::Retire { entry, reason } => retire(shelf, stamp, entry, reason, &mut events),
        Op::Decide {
            proposal,
            approve,
            reason,
        } => decide(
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

/// The id of a live entry a supersede or retire names, in the same scope.
fn target(shelf: &Shelf, reference: &str, scope: Scope) -> Result<String, Ack> {
    match shelf.resolve(reference) {
        Some(e) if e.status == Status::Active && e.scope == scope => Ok(e.id.clone()),
        Some(e) if e.status != Status::Active => Err(refuse(
            "invalid",
            format!("{} is already retired", e.handle),
        )),
        Some(e) => Err(refuse(
            "invalid",
            format!("{} is in another scope", e.handle),
        )),
        None => Err(refuse(
            "not-found",
            format!("no memory entry `{reference}`"),
        )),
    }
}

/// Refuse the same lesson twice: already remembered, already proposed, or
/// rejected in the last 30 days.
fn duplicate(shelf: &Shelf, stamp: &Stamp, new: &NewEntry, hash: &str) -> Option<Ack> {
    if let Some(e) = shelf.entries.values().find(|e| {
        e.status == Status::Active
            && e.scope == new.scope
            && content_hash(e.kind, &e.title, &e.body) == hash
    }) {
        return Some(refuse(
            "conflict",
            format!("already remembered as {}", e.handle),
        ));
    }
    shelf.proposals.values().find_map(|p| {
        let same = p.hash.as_deref() == Some(hash);
        match p.state {
            ProposalState::Open if same => {
                Some(refuse("conflict", format!("already proposed as {}", p.id)))
            }
            ProposalState::Rejected
                if same
                    && p.decided_ms
                        .is_some_and(|d| stamp.at_ms - d < REJECTION_HOLD_MS) =>
            {
                Some(refuse(
                    "conflict",
                    format!("a person rejected this lesson ({})", p.id),
                ))
            }
            _ => None,
        }
    })
}

fn save(shelf: &mut Shelf, stamp: &Stamp, new: &NewEntry, events: &mut Vec<Event>) -> Ack {
    let old = match new
        .supersedes
        .as_deref()
        .map(|r| target(shelf, r, new.scope))
    {
        Some(Err(ack)) => return ack,
        Some(Ok(id)) => Some(id),
        None => None,
    };
    let hash = content_hash(new.kind, &new.title, &new.body);
    if let Some(ack) = duplicate(shelf, stamp, new, &hash) {
        return ack;
    }
    let person = is_person(&stamp.actor);
    if new.scope == Scope::Team && !person {
        let id = mint("mp", &stamp.cid);
        let mut content = new.clone();
        content.supersedes.clone_from(&old);
        shelf.proposals.insert(
            id.clone(),
            Proposal {
                id: id.clone(),
                action: if old.is_some() {
                    Action::Supersede
                } else {
                    Action::Add
                },
                target: old,
                content: Some(content),
                reason: None,
                author: stamp.actor.clone(),
                hash: Some(hash),
                state: ProposalState::Open,
                decided_by: None,
                decision: None,
                result: None,
                created_ms: stamp.at_ms,
                decided_ms: None,
            },
        );
        events.push(Event::Proposal { id: id.clone() });
        return done(Outcome::Proposed, None, Some(id));
    }
    let trust = if person { Trust::Human } else { Trust::Agent };
    let id = create(
        shelf,
        stamp,
        new,
        old.as_deref(),
        trust,
        (None, None),
        events,
    );
    done(Outcome::Active, Some(id), None)
}

/// Write an entry, retiring the one it supersedes.
fn create(
    shelf: &mut Shelf,
    stamp: &Stamp,
    new: &NewEntry,
    old: Option<&str>,
    trust: Trust,
    (proposal, decided_by): (Option<String>, Option<String>),
    events: &mut Vec<Event>,
) -> String {
    let id = mint("mem", &stamp.cid);
    let author = shelf
        .proposals
        .get(proposal.as_deref().unwrap_or(""))
        .map_or_else(|| stamp.actor.clone(), |p| p.author.clone());
    shelf.entries.insert(
        id.clone(),
        Entry {
            id: id.clone(),
            handle: handle(&id),
            scope: new.scope,
            kind: new.kind,
            title: new.title.clone(),
            body: new.body.clone(),
            milestone: new.milestone.clone(),
            applies_to: new.applies_to.clone(),
            project: new.project.clone(),
            author,
            trust,
            status: Status::Active,
            reason: None,
            pinned: new.pinned && is_person(&stamp.actor),
            supersedes: old.map(str::to_owned),
            superseded_by: None,
            origin: new.origin.clone(),
            proposal,
            decided_by,
            rev: 1,
            created_ms: stamp.at_ms,
            updated_ms: stamp.at_ms,
        },
    );
    events.push(Event::Entry { id: id.clone() });
    if let Some(old) = old {
        end(shelf, stamp, old, Reason::Superseded, Some(&id), events);
    }
    id
}

/// Retire an entry.
fn end(
    shelf: &mut Shelf,
    stamp: &Stamp,
    id: &str,
    reason: Reason,
    by: Option<&str>,
    events: &mut Vec<Event>,
) {
    if let Some(e) = shelf
        .entries
        .get_mut(id)
        .filter(|e| e.status == Status::Active)
    {
        e.status = Status::Retired;
        e.reason = Some(reason);
        e.superseded_by = by.map(str::to_owned);
        e.rev += 1;
        e.updated_ms = stamp.at_ms;
        events.push(Event::Entry { id: id.to_owned() });
    }
}

fn retire(
    shelf: &mut Shelf,
    stamp: &Stamp,
    reference: &str,
    reason: &str,
    events: &mut Vec<Event>,
) -> Ack {
    let Some(scope) = shelf.resolve(reference).map(|e| e.scope) else {
        return refuse("not-found", format!("no memory entry `{reference}`"));
    };
    let id = match target(shelf, reference, scope) {
        Ok(id) => id,
        Err(ack) => return ack,
    };
    if scope == Scope::Team && !is_person(&stamp.actor) {
        if let Some(p) = shelf.proposals.values().find(|p| {
            p.state == ProposalState::Open
                && p.action == Action::Retire
                && p.target.as_deref() == Some(&id)
        }) {
            return refuse(
                "conflict",
                format!("its retirement is already proposed as {}", p.id),
            );
        }
        let pid = mint("mp", &stamp.cid);
        shelf.proposals.insert(
            pid.clone(),
            Proposal {
                id: pid.clone(),
                action: Action::Retire,
                target: Some(id),
                content: None,
                reason: Some(reason.to_owned()),
                author: stamp.actor.clone(),
                hash: None,
                state: ProposalState::Open,
                decided_by: None,
                decision: None,
                result: None,
                created_ms: stamp.at_ms,
                decided_ms: None,
            },
        );
        events.push(Event::Proposal { id: pid.clone() });
        return done(Outcome::Proposed, None, Some(pid));
    }
    end(shelf, stamp, &id, Reason::Forgotten, None, events);
    done(Outcome::Retired, Some(id), None)
}

fn decide(
    shelf: &mut Shelf,
    stamp: &Stamp,
    id: &str,
    approve: bool,
    reason: Option<&str>,
    events: &mut Vec<Event>,
) -> Ack {
    if !is_person(&stamp.actor) {
        return refuse("forbidden", "only a person can decide a memory proposal");
    }
    let Some(p) = shelf.proposals.get(id).cloned() else {
        return refuse("not-found", format!("no memory proposal `{id}`"));
    };
    if p.state != ProposalState::Open {
        return refuse(
            "invalid",
            format!("the proposal is already {:?}", p.state).to_lowercase(),
        );
    }
    let mut result = None;
    if approve {
        let trust = if is_person(&p.author) {
            Trust::Human
        } else {
            Trust::Confirmed
        };
        match (p.action, &p.content) {
            (Action::Retire, _) => {
                if let Some(t) = &p.target {
                    end(shelf, stamp, t, Reason::Forgotten, None, events);
                }
            }
            (_, Some(content)) => {
                let still = p.target.as_deref().filter(|t| {
                    shelf
                        .entries
                        .get(*t)
                        .is_some_and(|e| e.status == Status::Active)
                });
                let decided = (Some(p.id.clone()), Some(stamp.actor.clone()));
                result = Some(create(shelf, stamp, content, still, trust, decided, events));
            }
            (_, None) => {}
        }
    }
    let p = shelf.proposals.get_mut(id).expect("checked");
    p.state = if approve {
        ProposalState::Approved
    } else {
        ProposalState::Rejected
    };
    p.decided_by = Some(stamp.actor.clone());
    p.decision = reason.map(str::to_owned);
    p.decided_ms = Some(stamp.at_ms);
    p.result.clone_from(&result);
    events.push(Event::Proposal { id: id.to_owned() });
    let outcome = if approve {
        Outcome::Approved
    } else {
        Outcome::Rejected
    };
    done(outcome, result, Some(id.to_owned()))
}
