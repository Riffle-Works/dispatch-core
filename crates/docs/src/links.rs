//! Links, attachments, renames and deletes.
//!
//! A task has at most one spec. Moving or removing the spec or plan link of
//! an accepted doc is a person's call, since agents work from those.

use crate::model::{
    Attachment, IMAGE_BYTES_PER_DOC, IMAGES_PER_DOC, LINKS_PER_DOC, Link, Rel, Status, check_target,
};
use crate::review::is_person;
use crate::rules::{Ack, Event, Known, Outcome, Refusal, Step, done, forbidden, invalid, refuse};

impl Step<'_> {
    /// A link target checked and written canonically (`doc:<id>`), with
    /// its kind.
    fn target(
        &self,
        id: &str,
        target: &str,
        known: Known<'_>,
    ) -> Result<(&'static str, String), Ack> {
        let (kind, tid) = check_target(target).map_err(invalid)?;
        let kind = match kind {
            "task" => "task",
            "doc" => "doc",
            _ => "memory",
        };
        if kind == "doc" {
            return match self.lib.resolve(tid) {
                Some(d) if d.id != id => Ok((kind, format!("doc:{}", d.id))),
                Some(_) => Err(invalid("a doc does not link to itself")),
                None => Err(refuse(Refusal::NotFound {
                    what: format!("doc `{tid}`"),
                })),
            };
        }
        if known(kind, tid) {
            Ok((kind, target.to_owned()))
        } else {
            Err(refuse(Refusal::NotFound {
                what: format!("{kind} `{tid}`"),
            }))
        }
    }

    pub(crate) fn link(
        &mut self,
        reference: &str,
        target: &str,
        rel: Rel,
        remove: bool,
        replace: bool,
        known: Known<'_>,
    ) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        if doc.status == Status::Archived {
            return invalid(format!(
                "{} is archived; its links are read-only",
                doc.handle()
            ));
        }
        let (kind, target) = match self.target(&id, target, known) {
            Ok(t) => t,
            Err(ack) => return ack,
        };
        if rel != Rel::Context && kind != "task" {
            return invalid(format!("a {} link points at a task", rel.word()));
        }
        let person = is_person(&self.stamp.actor);
        let guarded = |status: Status, rel: Rel| status == Status::Accepted && rel != Rel::Context;
        if remove {
            let Some(at) = doc.links.iter().position(|l| l.target == target) else {
                return refuse(Refusal::NotFound {
                    what: format!("a link from {} to {target}", doc.handle()),
                });
            };
            if guarded(doc.status, doc.links[at].rel) && !person {
                return forbidden(
                    "only a person (decide-tier) unlinks an accepted doc's spec or plan",
                );
            }
            self.doc(&id).links.remove(at);
            self.changed(&id);
            return done(&self.lib.docs[&id], Outcome::Done);
        }
        if doc.links.iter().any(|l| l.target == target && l.rel == rel) {
            return done(doc, Outcome::Unchanged);
        }
        // Changing the rel of an existing link removes the old one, so the
        // same rule as removing it applies.
        if let Some(existing) = doc.links.iter().find(|l| l.target == target)
            && guarded(doc.status, existing.rel)
            && !person
        {
            return forbidden(
                "only a person (decide-tier) changes an accepted doc's spec or plan link",
            );
        }
        if doc.links.len() >= LINKS_PER_DOC {
            return invalid(format!("a doc has at most {LINKS_PER_DOC} links"));
        }
        // The task's spec, if another doc holds it.
        let holder = (rel == Rel::Spec)
            .then(|| {
                self.lib.docs.values().find(|d| {
                    d.id != id
                        && d.links
                            .iter()
                            .any(|l| l.target == target && l.rel == Rel::Spec)
                })
            })
            .flatten();
        if let Some(other) = holder {
            if !replace {
                return refuse(Refusal::Invalid {
                    message: format!("{target} already has a spec: {}", other.handle()),
                });
            }
            if guarded(other.status, Rel::Spec) && !person {
                return forbidden("only a person (decide-tier) replaces an accepted spec");
            }
            let other = other.id.clone();
            self.doc(&other)
                .links
                .retain(|l| !(l.target == target && l.rel == Rel::Spec));
            self.changed(&other);
        }
        let link = Link {
            target: target.clone(),
            rel,
            by: self.stamp.actor.clone(),
            at_ms: self.stamp.at_ms,
        };
        let d = self.doc(&id);
        d.links.retain(|l| l.target != target);
        d.links.push(link);
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    pub(crate) fn attach(&mut self, reference: &str, name: &str, mime: &str, bytes: u64) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        if doc.attachments.contains_key(name) {
            return done(doc, Outcome::Unchanged);
        }
        if doc.attachments.len() >= IMAGES_PER_DOC {
            return invalid(format!("at most {IMAGES_PER_DOC} images"));
        }
        let held: u64 = doc.attachments.values().map(|a| a.bytes).sum();
        if held + bytes > IMAGE_BYTES_PER_DOC {
            return invalid(format!("at most {IMAGE_BYTES_PER_DOC} bytes of images"));
        }
        let attachment = Attachment {
            name: name.to_owned(),
            mime: mime.to_owned(),
            bytes,
            by: self.stamp.actor.clone(),
            at_ms: self.stamp.at_ms,
        };
        self.doc(&id)
            .attachments
            .insert(name.to_owned(), attachment);
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    pub(crate) fn rename(&mut self, reference: &str, slug: &str) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        if self.lib.docs[&id].slug == slug {
            return done(&self.lib.docs[&id], Outcome::Unchanged);
        }
        match self.lib.slugs.get(slug) {
            Some(owner) if *owner != id => return invalid(format!("the slug `{slug}` is taken")),
            _ => {}
        }
        self.lib.slugs.insert(slug.to_owned(), id.clone());
        slug.clone_into(&mut self.doc(&id).slug);
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    pub(crate) fn delete(&mut self, reference: &str) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        if !is_person(&self.stamp.actor) {
            return forbidden("only a person can delete a doc");
        }
        self.lift_pages(&id);
        let doc = self.lib.docs.remove(&id).expect("resolved");
        self.lib.deleted.insert(id.clone());
        self.events.push(Event::Removed { doc: id.clone() });
        Ack::Done {
            doc: id,
            n: doc.head().n,
            outcome: Outcome::Done,
            proposal: None,
            mine: None,
            since: Vec::new(),
            reason: None,
        }
    }
}
