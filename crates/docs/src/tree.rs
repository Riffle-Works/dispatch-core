//! Docs as a tree: a doc's pages in their order, moving a doc, and what
//! becomes of a deleted doc's pages.
//!
//! A doc names its parent by id, in the same library (team docs under team
//! docs, personal under personal), and holds a number, `order`, that sorts
//! it among its siblings. A move takes the midpoint between its new
//! neighbours, so it changes only the doc moved; when two neighbours are
//! too close to split, the siblings are renumbered first.
//!
//! Deleting a doc keeps its pages: they move up to its parent, into the
//! place it held, in their order. Archiving one hides it from a tree that
//! leaves archived docs out, and its pages show in its place.

use schemars::JsonSchema;
use serde::Serialize;

use crate::model::Doc;
use crate::rules::{Ack, Library, Outcome, Step, done, invalid};

/// Past this depth a tree stops: deeper pages are cut, not looped on.
pub const MAX_DEPTH: usize = 64;

/// One doc and its pages.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Node {
    pub id: String,
    pub children: Vec<Node>,
}

/// A doc's parent, when it is in the library. A doc whose parent is gone
/// sits at the top.
pub fn parent_of<'a>(lib: &Library, doc: &'a Doc) -> Option<&'a str> {
    doc.parent
        .as_deref()
        .filter(|p| lib.docs.contains_key(*p) && *p != doc.id)
}

/// The pages of `parent` (none: the top), in order.
pub fn children<'a>(lib: &'a Library, parent: Option<&str>) -> Vec<&'a Doc> {
    let mut out: Vec<&Doc> = lib
        .docs
        .values()
        .filter(|d| parent_of(lib, d) == parent)
        .collect();
    out.sort_by(|a, b| {
        a.order
            .total_cmp(&b.order)
            .then_with(|| a.created_ms.cmp(&b.created_ms))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// The library as a tree. A doc `keep` refuses is left out and its pages
/// take its place.
pub fn tree(lib: &Library, keep: &dyn Fn(&Doc) -> bool) -> Vec<Node> {
    nodes(lib, None, keep, 0)
}

fn nodes(
    lib: &Library,
    parent: Option<&str>,
    keep: &dyn Fn(&Doc) -> bool,
    depth: usize,
) -> Vec<Node> {
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in children(lib, parent) {
        let kids = nodes(lib, Some(&d.id), keep, depth + 1);
        if keep(d) {
            out.push(Node {
                id: d.id.clone(),
                children: kids,
            });
        } else {
            out.extend(kids);
        }
    }
    out
}

/// Every doc above `id`, nearest first.
pub fn ancestors<'a>(lib: &'a Library, id: &str) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    let mut at = lib.docs.get(id);
    while let Some(d) = at {
        let Some(p) = parent_of(lib, d) else { break };
        if p == id || out.contains(&p) || out.len() >= MAX_DEPTH {
            break;
        }
        out.push(p);
        at = lib.docs.get(p);
    }
    out
}

/// The order that puts a new doc last among `parent`'s pages.
pub(crate) fn last(lib: &Library, parent: Option<&str>) -> f64 {
    children(lib, parent).last().map_or(1.0, |d| d.order + 1.0)
}

/// Between `lo` and `hi`, when there is room.
fn between(lo: f64, hi: f64) -> Option<f64> {
    let mid = lo + (hi - lo) / 2.0;
    (mid > lo && mid < hi).then_some(mid)
}

impl Step<'_> {
    pub(crate) fn move_doc(
        &mut self,
        reference: &str,
        parent: Option<&str>,
        before: Option<&str>,
    ) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let parent = match parent.map(|p| self.find(p)).transpose() {
            Ok(p) => p,
            Err(ack) => return ack,
        };
        if let Some(p) = &parent
            && (*p == id || ancestors(self.lib, p).contains(&id.as_str()))
        {
            return invalid(format!(
                "{} cannot go under itself or one of its pages",
                self.lib.docs[&id].handle()
            ));
        }
        let before = match before.map(|b| self.find(b)).transpose() {
            Ok(b) => b,
            Err(ack) => return ack,
        };
        let siblings: Vec<String> = children(self.lib, parent.as_deref())
            .into_iter()
            .map(|d| d.id.clone())
            .filter(|d| *d != id)
            .collect();
        let at = match &before {
            None => siblings.len(),
            Some(b) => match siblings.iter().position(|s| s == b) {
                Some(i) => i,
                None => {
                    return invalid(format!("{} is not a page there", self.lib.docs[b].handle()));
                }
            },
        };
        let doc = &self.lib.docs[&id];
        let now: Vec<String> = children(self.lib, parent_of(self.lib, doc))
            .into_iter()
            .map(|d| d.id.clone())
            .collect();
        let here = parent_of(self.lib, doc).map(str::to_owned) == parent;
        if here && now.iter().position(|s| *s == id) == Some(at) {
            return done(doc, Outcome::Unchanged);
        }
        let order = self.slot(&siblings, at);
        let d = self.doc(&id);
        d.parent = parent;
        d.order = order;
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    /// The order for position `at` among `siblings` (in order), renumbering
    /// them when their neighbours are too close to split.
    fn slot(&mut self, siblings: &[String], at: usize) -> f64 {
        let order = |s: &Self, i: usize| s.lib.docs[&siblings[i]].order;
        let found = match (at.checked_sub(1), siblings.get(at)) {
            (None, None) => Some(1.0),
            (Some(lo), None) => Some(order(self, lo) + 1.0),
            (None, Some(_)) => Some(order(self, at) - 1.0),
            (Some(lo), Some(_)) => between(order(self, lo), order(self, at)),
        };
        if let Some(o) = found {
            return o;
        }
        for (i, s) in siblings.iter().enumerate() {
            let want = 2.0 * (i as f64 + 1.0);
            if self.lib.docs[s].order != want {
                self.doc(s).order = want;
                self.changed(s);
            }
        }
        2.0 * at as f64 + 1.0
    }

    /// Before `id` is deleted: its pages move up into its place.
    pub(crate) fn lift_pages(&mut self, id: &str) {
        let doc = &self.lib.docs[id];
        let parent = parent_of(self.lib, doc).map(str::to_owned);
        let pages: Vec<String> = children(self.lib, Some(id))
            .into_iter()
            .map(|d| d.id.clone())
            .collect();
        if pages.is_empty() {
            return;
        }
        let siblings: Vec<String> = children(self.lib, parent.as_deref())
            .into_iter()
            .map(|d| d.id.clone())
            .collect();
        let at = siblings
            .iter()
            .position(|s| s == id)
            .unwrap_or(siblings.len());
        let lo = self.lib.docs[id].order;
        let hi = siblings
            .get(at + 1)
            .map_or(lo + 1.0, |s| self.lib.docs[s].order);
        let step = (hi - lo) / (pages.len() as f64 + 1.0);
        let orders: Vec<f64> = (1..=pages.len()).map(|k| lo + step * k as f64).collect();
        let spaced = orders.windows(2).all(|w| w[0] < w[1])
            && orders.first().is_some_and(|o| *o > lo)
            && orders.last().is_some_and(|o| *o < hi);
        for (page, order) in pages.iter().zip(&orders) {
            let d = self.doc(page);
            d.parent.clone_from(&parent);
            d.order = *order;
            self.changed(page);
        }
        if !spaced {
            // Too close to split: number the new siblings afresh.
            let mut all: Vec<String> = siblings.clone();
            all.splice(at..=at, pages);
            for (i, s) in all.iter().enumerate() {
                self.doc(s).order = 2.0 * (i as f64 + 1.0);
                self.changed(s);
            }
        }
    }
}
