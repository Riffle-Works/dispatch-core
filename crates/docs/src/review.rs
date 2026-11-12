//! Review: which revisions carry agent text nobody has checked, and the
//! steps a person takes on a doc (accept, reopen, archive, restore, mark
//! reviewed, approve or reject a proposal).
//!
//! Until sessions arrive (phase 3) the core cannot tell a person from an
//! agent by its token, so an actor named `human:…` is a person and anything
//! else (`run:…`, `agent:…`) is not. Only a person decides.

use crate::merge::{Merged, merge3};
use crate::model::{BODY_BYTES, Cause, Doc, ProposalState, Revision, Status};
use crate::rules::{Ack, Outcome, Step, done, forbidden, invalid};

/// Whether an actor is a person, who may decide.
pub fn is_person(actor: &str) -> bool {
    actor.starts_with("human:")
}

/// Whether a revision's own text needs review: a sync or merge adds none
/// of its own, a restore always does, and otherwise anything not written by
/// a person does.
fn tainted(rev: &Revision) -> bool {
    match rev.cause {
        Cause::Sync | Cause::Merge => false,
        Cause::Restore => true,
        _ => !is_person(&rev.author),
    }
}

/// Whether a new revision of `doc` starts out unreviewed. An approval takes
/// only the head's state (the person approving read the proposal); anything
/// else also carries any unreviewed parent's state forward.
pub fn unreviewed_at_creation(doc: &Doc, rev: &Revision) -> bool {
    let carries = |id: &String| {
        doc.revisions
            .iter()
            .find(|r| r.id == *id)
            .is_some_and(|r| doc.carries(r.n))
            || doc.proposals.get(id).is_some_and(|p| p.unreviewed)
    };
    if rev.cause == Cause::Approve {
        return tainted(rev) || rev.parents.first().is_some_and(carries);
    }
    tainted(rev) || rev.parents.iter().any(carries)
}

/// The reason given to proposals a status change closes.
fn withdrawn_because(status: Status) -> &'static str {
    match status {
        Status::Archived => "the doc was archived",
        _ => "the doc was reopened as a draft; write to it directly",
    }
}

impl Step<'_> {
    fn person(&self, what: &str) -> Result<(), Ack> {
        if is_person(&self.stamp.actor) {
            Ok(())
        } else {
            Err(forbidden(format!("only a person can {what}")))
        }
    }

    pub(crate) fn status(&mut self, reference: &str, status: Status) -> Ack {
        let id = match self.find(reference).and_then(|id| {
            self.person("change a doc's status")?;
            Ok(id)
        }) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        if doc.status == status {
            return done(doc, Outcome::Unchanged);
        }
        if status == Status::Accepted && doc.conflicted() {
            return invalid(format!(
                "{} holds merge markers; resolve them before accepting",
                doc.handle()
            ));
        }
        let at = self.stamp.at_ms;
        let from = doc.status;
        let d = self.doc(&id);
        if status != Status::Accepted || from == Status::Archived {
            for p in d.proposals.values_mut() {
                if p.state == ProposalState::Open {
                    p.state = ProposalState::Withdrawn;
                    p.reason = Some(withdrawn_because(status).into());
                    p.decided_ms = Some(at);
                }
            }
        }
        if status == Status::Accepted {
            // Accepting is a review of the head.
            let head = d.head().n;
            d.reviewed.insert(head);
        }
        d.archived_from = (status == Status::Archived).then_some(from);
        d.status = status;
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    pub(crate) fn review(&mut self, reference: &str) -> Ack {
        let id = match self.find(reference).and_then(|id| {
            self.person("mark a doc reviewed")?;
            Ok(id)
        }) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let head = self.lib.docs[&id].head().n;
        if !self.doc(&id).reviewed.insert(head) {
            return done(&self.lib.docs[&id], Outcome::Unchanged);
        }
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    pub(crate) fn decide(
        &mut self,
        reference: &str,
        proposal: &str,
        approve: bool,
        reason: Option<&str>,
    ) -> Ack {
        let id = match self.find(reference).and_then(|id| {
            self.person("decide a proposal")?;
            Ok(id)
        }) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        let Some(p) = doc.proposals.get(proposal) else {
            return invalid(format!("{} has no proposal `{proposal}`", doc.handle()));
        };
        if p.state != ProposalState::Open {
            let state = serde_json::to_value(p.state).unwrap_or_default();
            return invalid(format!(
                "the proposal is {}; nothing changed",
                state.as_str().unwrap_or("closed")
            ));
        }
        let at = self.stamp.at_ms;
        let actor = self.stamp.actor.clone();
        if !approve {
            let p = self.doc(&id).proposals.get_mut(proposal).expect("checked");
            p.state = ProposalState::Rejected;
            p.decided_by = Some(actor);
            p.reason = reason.map(str::to_owned);
            p.decided_ms = Some(at);
            self.changed(&id);
            return done(&self.lib.docs[&id], Outcome::Rejected);
        }
        let head = doc.head();
        let base = doc.revision(p.base).map_or("", |r| r.body.as_str());
        let failure = match merge3(base, &head.body, &p.body) {
            Merged::Conflict(_) => Err(format!("conflicts with rev {}", head.n)),
            Merged::Clean(body) if body.len() > BODY_BYTES => {
                Err("merged body over the limit".to_owned())
            }
            Merged::Clean(body) => Ok(body),
        };
        let (p_id, p_title) = (p.id.clone(), p.title.clone());
        match failure {
            Err(why) => {
                let p = self.doc(&id).proposals.get_mut(proposal).expect("checked");
                p.state = ProposalState::Failed;
                p.reason = Some(why.clone());
                p.decided_by = Some(actor);
                p.decided_ms = Some(at);
                self.changed(&id);
                let mut ack = done(&self.lib.docs[&id], Outcome::Failed);
                if let Ack::Done { reason, .. } = &mut ack {
                    *reason = Some(why);
                }
                ack
            }
            Ok(body) => {
                let doc = &self.lib.docs[&id];
                let parents = vec![doc.head().id.clone(), p_id];
                let summary = format!("approved {proposal}");
                let rev = self.revision(
                    doc,
                    "a",
                    parents,
                    (&p_title, &body),
                    Cause::Approve,
                    summary,
                );
                let n = rev.n;
                let d = self.doc(&id);
                d.revisions.push(rev);
                let p = d.proposals.get_mut(proposal).expect("checked");
                p.state = ProposalState::Approved;
                p.decided_by = Some(actor);
                p.result = Some(n);
                p.decided_ms = Some(at);
                self.changed(&id);
                done(&self.lib.docs[&id], Outcome::Approved)
            }
        }
    }
}
