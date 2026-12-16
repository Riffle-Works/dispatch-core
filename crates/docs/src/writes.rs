//! The writing rules: creating a doc, section edits, whole-body saves that
//! merge with a moved head, and proposals on accepted team docs.

use std::collections::{BTreeMap, BTreeSet};

use crate::merge::{Merged, marked, merge3};
use crate::model::{
    BODY_BYTES, Cause, Doc, Proposal, ProposalState, Revision, Scope, Status, hash, slug_of,
};
use crate::ops::{DocOp, apply as apply_ops};
use crate::review::is_person;
use crate::rules::{
    Ack, Event, Known, NewDoc, Outcome, Refusal, Since, Step, done, invalid, mint, refuse,
};

impl Step<'_> {
    pub(crate) fn create(&mut self, new: &NewDoc, known: Known<'_>) -> Ack {
        let NewDoc {
            slug,
            title,
            body,
            scope,
            links,
            origin,
            parent,
        } = new;
        let (parent, order) = match parent.as_deref() {
            None => (None, crate::tree::last(self.lib, None)),
            Some(r) => match self.find(r) {
                Ok(p) if crate::tree::level_under(self.lib, Some(&p)) > crate::tree::MAX_DEPTH => {
                    return invalid(format!(
                        "a tree is at most {} levels deep",
                        crate::tree::MAX_DEPTH
                    ));
                }
                Ok(p) => {
                    let order = crate::tree::last(self.lib, Some(&p));
                    (Some(p), order)
                }
                Err(ack) => return ack,
            },
        };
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
            parent,
            order,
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
    pub(crate) fn route(&self, id: &str) -> Result<bool, Ack> {
        let doc = &self.lib.docs[id];
        match doc.status {
            Status::Archived => Err(refuse(Refusal::Invalid {
                message: format!("{} is archived; restore it first", doc.handle()),
            })),
            Status::Accepted => Ok(doc.scope == Scope::Team && !is_person(&self.stamp.actor)),
            Status::Draft => Ok(false),
        }
    }

    pub(crate) fn edit(&mut self, reference: &str, ops: &[DocOp], base: Option<u32>) -> Ack {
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

    pub(crate) fn save(
        &mut self,
        reference: &str,
        mine: &str,
        title: Option<&str>,
        base: u32,
    ) -> Ack {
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
    pub(crate) fn write(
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
