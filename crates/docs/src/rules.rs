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

use crate::merge::{Hunk, Merged, marked, merge3};
use crate::model::{
    BODY_BYTES, Cause, Doc, Proposal, ProposalState, Rel, Revision, Scope, Status, hash, slug_of,
};
use crate::ops::{DocOp, apply as apply_ops};
use crate::review::{is_person, unreviewed_at_creation};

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

    fn create(&mut self, new: &NewDoc, known: Known<'_>) -> Ack {
        let NewDoc {
            slug,
            title,
            body,
            scope,
            links,
            origin,
        } = new;
        let slug = match slug.as_deref() {
            Some(s) if self.lib.slugs.contains_key(s) => {
                return invalid(format!("the slug `{s}` is taken"));
            }
            Some(s) => s.to_owned(),
            None => {
                let base = slug_of(title);
                let mut slug = base.clone();
                let mut n = 1;
                while self.lib.slugs.contains_key(&slug) {
                    n += 1;
                    slug = format!("{base}-{n}");
                }
                slug
            }
        };
        let mut id = mint("doc", &self.stamp.cid, "");
        let mut attempt = 0;
        while self.lib.docs.contains_key(&id) || self.lib.deleted.contains(&id) {
            attempt += 1;
            id = mint("doc", &self.stamp.cid, &attempt.to_string());
        }
        let (actor, at) = (self.stamp.actor.clone(), self.stamp.at_ms);
        let first = Revision {
            n: 1,
            id: mint("rev", &self.stamp.cid, &id),
            parents: Vec::new(),
            title: title.to_owned(),
            body: body.to_owned(),
            author: actor.clone(),
            cause: Cause::Create,
            summary: "created".into(),
            hash: hash(body),
            at_ms: at,
            unreviewed: !is_person(&actor),
        };
        let doc = Doc {
            id: id.clone(),
            slug: slug.clone(),
            scope: *scope,
            status: Status::Draft,
            archived_from: None,
            revisions: vec![first],
            reviewed: BTreeSet::new(),
            links: Vec::new(),
            attachments: BTreeMap::new(),
            proposals: BTreeMap::new(),
            origin: origin.clone(),
            created_by: actor.clone(),
            created_ms: at,
            updated_by: actor,
            updated_ms: at,
        };
        self.lib.docs.insert(id.clone(), doc);
        self.lib.slugs.insert(slug, id.clone());
        for link in links {
            if let Ack::Refused(refusal) =
                self.link(&id, &link.target, link.rel, false, false, known)
            {
                // A create with a bad link is refused whole.
                self.lib.docs.remove(&id);
                self.lib.slugs.retain(|_, v| *v != id);
                self.events.clear();
                return Ack::Refused(refusal);
            }
        }
        self.events
            .retain(|e| !matches!(e, Event::Changed { doc } if *doc == id));
        self.events.push(Event::Changed { doc: id.clone() });
        done(&self.lib.docs[&id], Outcome::Created)
    }

    /// Where a write goes: refused, straight to the doc, or a proposal.
    fn route(&self, id: &str) -> Result<bool, Ack> {
        let doc = &self.lib.docs[id];
        match doc.status {
            Status::Archived => Err(refuse(Refusal::Invalid {
                message: format!("{} is archived; restore it first", doc.handle()),
            })),
            Status::Accepted => Ok(doc.scope == Scope::Team && !is_person(&self.stamp.actor)),
            Status::Draft => Ok(false),
        }
    }

    fn edit(&mut self, reference: &str, ops: &[DocOp], base: Option<u32>) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let propose = match self.route(&id) {
            Ok(p) => p,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        if let Some(b) = base
            && doc.revision(b).is_none()
        {
            return invalid(format!("rev {b} is not a revision of {}", doc.handle()));
        }
        let since: Vec<Since> = base.map_or_else(Vec::new, |b| {
            doc.revisions
                .iter()
                .filter(|r| r.n > b)
                .map(|r| Since {
                    n: r.n,
                    author: r.author.clone(),
                    summary: r.summary.clone(),
                })
                .collect()
        });
        let open = doc.open_proposal(&self.stamp.actor).filter(|_| propose);
        let (title, body) = open.map_or_else(
            || (doc.head().title.as_str(), doc.head().body.as_str()),
            |p| (p.title.as_str(), p.body.as_str()),
        );
        let edited = match apply_ops(title, body, ops) {
            Ok(e) => e,
            Err(message) => return invalid(message),
        };
        let mut ack = self.write(
            &id,
            propose,
            &edited.title,
            &edited.body,
            Cause::Edit,
            edited.summary,
        );
        if let Ack::Done { since: s, .. } = &mut ack {
            *s = since;
        }
        ack
    }

    fn save(&mut self, reference: &str, mine: &str, title: Option<&str>, base: u32) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let propose = match self.route(&id) {
            Ok(p) => p,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        let Some(base_rev) = doc.revision(base) else {
            return invalid(format!("rev {base} is not a revision of {}", doc.handle()));
        };
        let open = doc.open_proposal(&self.stamp.actor).filter(|_| propose);
        let (head_n, head_author) = (doc.head().n, doc.head().author.clone());
        let (head_title, head_body) = open.map_or_else(
            || (doc.head().title.clone(), doc.head().body.clone()),
            |p| (p.title.clone(), p.body.clone()),
        );
        let title = match title {
            Some(t) if t != base_rev.title => t.to_owned(),
            _ if base == head_n && open.is_none() => title.unwrap_or(&head_title).to_owned(),
            _ => head_title.clone(),
        };
        if base == head_n && open.is_none() || mine == head_body {
            return self.write(&id, propose, &title, mine, Cause::Save, "saved".into());
        }
        if mine == base_rev.body {
            // A stale save that adds nothing: the head already holds more.
            let mut ack = done(doc, Outcome::Merged);
            if let Ack::Done { mine: m, .. } = &mut ack {
                *m = Some(base);
            }
            return ack;
        }
        let base_body = base_rev.body.clone();
        match merge3(&base_body, &head_body, mine) {
            Merged::Conflict(hunks) => refuse(Refusal::Conflict {
                message: format!("rev {head_n} by {head_author} changed the same lines"),
                head: head_n,
                hunks,
                marked: marked(
                    &base_body,
                    &head_body,
                    mine,
                    [
                        &format!("head (rev {head_n}, {head_author})"),
                        &format!("base (rev {base})"),
                        "yours",
                    ],
                ),
            }),
            Merged::Clean(merged) if merged.len() > BODY_BYTES => {
                invalid("the merged body is over the limit; split the doc")
            }
            Merged::Clean(merged) if propose => {
                self.write(&id, true, &title, &merged, Cause::Save, "saved".into())
            }
            Merged::Clean(merged) => self.merge_save(&id, base, &title, mine, &merged),
        }
    }

    /// A clean merge of a stale save: the caller's text as its own revision
    /// on the base, then a merge of it with the head.
    fn merge_save(&mut self, id: &str, base: u32, title: &str, mine: &str, merged: &str) -> Ack {
        let doc = &self.lib.docs[id];
        let head = doc.head().clone();
        let base_id = doc.revision(base).map(|r| r.id.clone()).unwrap_or_default();
        let x = self.revision(
            doc,
            "x",
            vec![base_id],
            (title, mine),
            Cause::Save,
            "saved".into(),
        );
        let x_n = x.n;
        let x_id = x.id.clone();
        self.doc(id).revisions.push(x);
        let doc = &self.lib.docs[id];
        let m = self.revision(
            doc,
            "m",
            vec![head.id.clone(), x_id],
            (title, merged),
            Cause::Merge,
            format!("merged with rev {} by {}", head.n, head.author),
        );
        self.doc(id).revisions.push(m);
        self.changed(id);
        let mut ack = done(&self.lib.docs[id], Outcome::Merged);
        if let Ack::Done { mine, .. } = &mut ack {
            *mine = Some(x_n);
        }
        ack
    }

    /// Store a write: a new revision, or the author's proposal.
    fn write(
        &mut self,
        id: &str,
        propose: bool,
        title: &str,
        body: &str,
        cause: Cause,
        summary: String,
    ) -> Ack {
        let doc = &self.lib.docs[id];
        if propose {
            return self.propose(id, title, body);
        }
        if body == doc.head().body && title == doc.head().title {
            return done(doc, Outcome::Unchanged);
        }
        let parents = vec![doc.head().id.clone()];
        let rev = self.revision(doc, "s", parents, (title, body), cause, summary);
        self.doc(id).revisions.push(rev);
        self.changed(id);
        done(&self.lib.docs[id], Outcome::Saved)
    }

    /// Open or extend the author's proposal on an accepted doc.
    fn propose(&mut self, id: &str, title: &str, body: &str) -> Ack {
        let doc = &self.lib.docs[id];
        if body == doc.head().body && title == doc.head().title {
            return done(doc, Outcome::Unchanged);
        }
        let actor = self.stamp.actor.clone();
        if let Some(same) = doc
            .proposals
            .values()
            .find(|p| p.state == ProposalState::Open && p.author != actor && p.body == body)
        {
            return invalid(format!(
                "the same change is already proposed as {}",
                same.id
            ));
        }
        let pid = match doc.open_proposal(&actor) {
            Some(p) if p.body == body && p.title == title => {
                let mut ack = done(doc, Outcome::Unchanged);
                if let Ack::Done { proposal, .. } = &mut ack {
                    *proposal = Some(p.id.clone());
                }
                return ack;
            }
            Some(p) => p.id.clone(),
            None => mint("rev", &self.stamp.cid, &format!("{id}/p")),
        };
        let head = doc.head().n;
        let at = self.stamp.at_ms;
        let unreviewed = !is_person(&actor) || doc.carries(head);
        let p = self
            .doc(id)
            .proposals
            .entry(pid.clone())
            .or_insert(Proposal {
                id: pid.clone(),
                base: head,
                title: String::new(),
                body: String::new(),
                author: actor,
                state: ProposalState::Open,
                decided_by: None,
                reason: None,
                result: None,
                unreviewed,
                created_ms: at,
                decided_ms: None,
            });
        title.clone_into(&mut p.title);
        body.clone_into(&mut p.body);
        self.changed(id);
        let mut ack = done(&self.lib.docs[id], Outcome::Proposed);
        if let Ack::Done { proposal, .. } = &mut ack {
            *proposal = Some(pid);
        }
        ack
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
