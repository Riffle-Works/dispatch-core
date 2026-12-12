//! The rules that decide every change to a project's docs.
//!
//! Like `home`'s, they are pure: a library, a stamp and one op in; the
//! library changed and an answer out. Team docs are decided by these rules
//! inside the project's line; personal docs by the same rules over the
//! machine's own library.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};

use crate::merge::Hunk;
use crate::model::{Cause, Doc, Rel, Revision, Scope, Status, hash};
use crate::ops::DocOp;
use crate::review::unreviewed_at_creation;

/// Every doc of one project's line (or of this machine, for personal docs).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Library {
    pub docs: BTreeMap<String, Doc>,
    /// Every slug ever used, current or retired, to its doc's id. A retired
    /// slug keeps resolving and is never reused.
    pub slugs: BTreeMap<String, String>,
    /// Ids of deleted docs, never reused.
    pub deleted: BTreeSet<String>,
}

impl Library {
    /// A doc by id or by any slug it has had.
    pub fn resolve(&self, reference: &str) -> Option<&Doc> {
        let reference = reference.trim_start_matches('~');
        self.docs
            .get(reference)
            .or_else(|| self.slugs.get(reference).and_then(|id| self.docs.get(id)))
    }
}

/// A link asked for when a doc is created.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NewLink {
    pub target: String,
    pub rel: Rel,
}

/// A doc to create.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewDoc {
    pub slug: Option<String>,
    pub title: String,
    pub body: String,
    pub scope: Scope,
    #[serde(default)]
    pub links: Vec<NewLink>,
    #[serde(default)]
    pub origin: Option<String>,
    /// The doc it is a page of: an id or slug in the same library. It goes
    /// last among that doc's pages.
    #[serde(default)]
    pub parent: Option<String>,
}

/// One change to a library, as the log stores it. Values are checked when
/// the op is admitted; the rules check only what depends on the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    Create(NewDoc),
    /// Section ops, against the head (or the revision `base` the caller read).
    Edit {
        doc: String,
        ops: Vec<DocOp>,
        base: Option<u32>,
    },
    /// A whole body, against the revision the caller read.
    Save {
        doc: String,
        body: String,
        title: Option<String>,
        base: u32,
    },
    Status {
        doc: String,
        status: Status,
    },
    /// Mark the head reviewed.
    Review {
        doc: String,
    },
    Decide {
        doc: String,
        proposal: String,
        approve: bool,
        reason: Option<String>,
    },
    Link {
        doc: String,
        target: String,
        rel: Rel,
        #[serde(default)]
        remove: bool,
        #[serde(default)]
        replace: bool,
    },
    Attach {
        doc: String,
        name: String,
        mime: String,
        bytes: u64,
    },
    Rename {
        doc: String,
        slug: String,
    },
    /// Put a doc under another (none: at the top), just before the sibling
    /// `before` there, or last.
    Move {
        doc: String,
        parent: Option<String>,
        before: Option<String>,
    },
    /// A new revision with an older revision's title and body.
    Revert {
        doc: String,
        rev: u32,
    },
    /// Its pages move up into its place.
    Delete {
        doc: String,
    },
}

/// What became of a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Created,
    Saved,
    Merged,
    Proposed,
    Unchanged,
    Approved,
    Rejected,
    /// An approval that could not be applied; `reason` says why.
    Failed,
    Done,
}

/// A revision made since the base the caller read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Since {
    pub n: u32,
    pub author: String,
    pub summary: String,
}

/// Why an op was refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "kebab-case")]
pub enum Refusal {
    NotFound {
        what: String,
    },
    Invalid {
        message: String,
    },
    Forbidden {
        message: String,
    },
    /// A whole-body save whose changes overlap the head's. Nothing stored.
    Conflict {
        message: String,
        head: u32,
        hunks: Vec<Hunk>,
        marked: String,
    },
}

/// The answer to an op.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ack {
    Done {
        doc: String,
        /// The head after the op.
        n: u32,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proposal: Option<String>,
        /// A merged save: the revision holding the caller's own text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mine: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        since: Vec<Since>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Refused(Refusal),
}

/// What changed, by doc id. Subscribers read the doc's new summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Changed { doc: String },
    Removed { doc: String },
}

/// Tells the rules whether a `task:` or `memory:` target exists.
pub type Known<'a> = &'a dyn Fn(&str, &str) -> bool;

/// Apply one op. Returns the answer and what changed; no event means the
/// library was left exactly as it was.
pub fn apply(lib: &mut Library, stamp: &Stamp, op: &Op, known: Known<'_>) -> (Ack, Vec<Event>) {
    let mut step = Step {
        lib,
        stamp,
        events: Vec::new(),
    };
    let ack = step.run(op, known);
    (ack, step.events)
}

pub(crate) struct Step<'a> {
    pub lib: &'a mut Library,
    pub stamp: &'a Stamp,
    pub events: Vec<Event>,
}

pub(crate) fn refuse(refusal: Refusal) -> Ack {
    Ack::Refused(refusal)
}

pub(crate) fn invalid(message: impl Into<String>) -> Ack {
    refuse(Refusal::Invalid {
        message: message.into(),
    })
}

pub(crate) fn forbidden(message: impl Into<String>) -> Ack {
    refuse(Refusal::Forbidden {
        message: message.into(),
    })
}

pub(crate) fn done(doc: &Doc, outcome: Outcome) -> Ack {
    Ack::Done {
        doc: doc.id.clone(),
        n: doc.head().n,
        outcome,
        proposal: None,
        mine: None,
        since: Vec::new(),
        reason: None,
    }
}

/// An id drawn from the command's id, so every replay mints the same one.
pub(crate) fn mint(prefix: &str, cid: &str, salt: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cid.bytes().chain([0]).chain(salt.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{prefix}-{hash:016x}")
}

impl Step<'_> {
    fn run(&mut self, op: &Op, known: Known<'_>) -> Ack {
        match op {
            Op::Create(new) => self.create(new, known),
            Op::Edit { doc, ops, base } => self.edit(doc, ops, *base),
            Op::Save {
                doc,
                body,
                title,
                base,
            } => self.save(doc, body, title.as_deref(), *base),
            Op::Status { doc, status } => self.status(doc, *status),
            Op::Review { doc } => self.review(doc),
            Op::Decide {
                doc,
                proposal,
                approve,
                reason,
            } => self.decide(doc, proposal, *approve, reason.as_deref()),
            Op::Link {
                doc,
                target,
                rel,
                remove,
                replace,
            } => self.link(doc, target, *rel, *remove, *replace, known),
            Op::Attach {
                doc,
                name,
                mime,
                bytes,
            } => self.attach(doc, name, mime, *bytes),
            Op::Rename { doc, slug } => self.rename(doc, slug),
            Op::Move {
                doc,
                parent,
                before,
            } => self.move_doc(doc, parent.as_deref(), before.as_deref()),
            Op::Revert { doc, rev } => self.revert(doc, *rev),
            Op::Delete { doc } => self.delete(doc),
        }
    }

    /// The id of a doc a reference names, or the refusal to answer with.
    pub(crate) fn find(&self, reference: &str) -> Result<String, Ack> {
        self.lib
            .resolve(reference)
            .map(|d| d.id.clone())
            .ok_or_else(|| {
                refuse(Refusal::NotFound {
                    what: format!("doc `{reference}`"),
                })
            })
    }

    pub(crate) fn doc(&mut self, id: &str) -> &mut Doc {
        self.lib.docs.get_mut(id).expect("a resolved doc exists")
    }

    pub(crate) fn changed(&mut self, id: &str) {
        let (actor, at) = (self.stamp.actor.clone(), self.stamp.at_ms);
        let doc = self.doc(id);
        doc.updated_by = actor;
        doc.updated_ms = at;
        self.events.push(Event::Changed { doc: id.to_owned() });
    }

    /// A new revision on top of the head.
    pub(crate) fn revision(
        &self,
        doc: &Doc,
        salt: &str,
        parents: Vec<String>,
        (title, body): (&str, &str),
        cause: Cause,
        summary: String,
    ) -> Revision {
        let mut rev = Revision {
            n: doc.head().n + 1,
            id: mint("rev", &self.stamp.cid, &format!("{}/{salt}", doc.id)),
            parents,
            title: title.to_owned(),
            body: body.to_owned(),
            author: self.stamp.actor.clone(),
            cause,
            summary,
            hash: hash(body),
            at_ms: self.stamp.at_ms,
            unreviewed: false,
        };
        rev.unreviewed = unreviewed_at_creation(doc, &rev);
        rev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_ids_are_stable_and_salted() {
        assert_eq!(mint("doc", "c1", ""), mint("doc", "c1", ""));
        assert_ne!(mint("doc", "c1", ""), mint("doc", "c1", "1"));
        assert!(mint("rev", "c1", "x").starts_with("rev-"));
    }
}
