//! Docs as a tree: a doc's pages in their order, moving a doc, and what
//! becomes of a deleted doc's pages.
//!
//! A doc names its parent by id, in the same library (team docs under team
//! docs, personal under personal), and holds a number, `order`, that sorts
//! it among its siblings. A move takes the midpoint between its new
//! neighbours, so it changes only the doc moved; when two neighbours are
//! too close to split, the siblings are renumbered first.
//!
//! A tree is at most [`MAX_DEPTH`] levels deep, and a doc never goes under
//! itself or one of its pages. Deleting a doc keeps its pages: they move up
//! to its parent, into the place it held, in their order. Archiving one
//! hides it from a tree that leaves archived docs out, and its pages show
//! in its place.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::Serialize;

use crate::model::Doc;
use crate::rules::{Ack, Library, Outcome, Step, done, invalid};

/// The most levels a tree has: a doc at the top is level 1.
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
/// take its place. Every doc shows once: one in a loop of parents (which
/// the rules never make) is put at the top.
pub fn tree(lib: &Library, keep: &dyn Fn(&Doc) -> bool) -> Vec<Node> {
    let mut seen = BTreeSet::new();
    let mut out = nodes(lib, None, keep, &mut seen, 1);
    for doc in lib.docs.values() {
        if !seen.contains(doc.id.as_str()) {
            out.extend(place(lib, doc, keep, &mut seen, 1));
        }
    }
    out
}

fn nodes<'a>(
    lib: &'a Library,
    parent: Option<&str>,
    keep: &dyn Fn(&Doc) -> bool,
    seen: &mut BTreeSet<&'a str>,
    level: usize,
) -> Vec<Node> {
    let mut out = Vec::new();
    for doc in children(lib, parent) {
        out.extend(place(lib, doc, keep, seen, level));
    }
    out
}

/// One doc at `level` with its pages, or its pages alone when it is not
/// kept. Past [`MAX_DEPTH`] the walk stops; `tree` puts what is left at the
/// top, so a chain deeper than the rules allow cannot exhaust the stack.
fn place<'a>(
    lib: &'a Library,
    doc: &'a Doc,
    keep: &dyn Fn(&Doc) -> bool,
    seen: &mut BTreeSet<&'a str>,
    level: usize,
) -> Vec<Node> {
    if level > MAX_DEPTH || !seen.insert(doc.id.as_str()) {
        return Vec::new();
    }
    let kids = nodes(lib, Some(&doc.id), keep, seen, level + 1);
    if keep(doc) {
        vec![Node {
            id: doc.id.clone(),
            children: kids,
        }]
    } else {
        kids
    }
}

/// Every doc above `id`, nearest first, however deep. A loop of parents
/// stops at the first repeat.
pub fn ancestors<'a>(lib: &'a Library, id: &str) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut at = lib.docs.get(id);
    while let Some(doc) = at {
        let Some(up) = parent_of(lib, doc) else { break };
        if up == id || !seen.insert(up) {
            break;
        }
        out.push(up);
        at = lib.docs.get(up);
    }
    out
}

/// Levels from `id` down to its deepest page: 1 for a doc without pages.
fn height(lib: &Library, id: &str) -> usize {
    let mut level: Vec<&str> = vec![id];
    let mut seen: BTreeSet<&str> = level.iter().copied().collect();
    let mut levels = 0;
    while !level.is_empty() {
        levels += 1;
        level = level
            .iter()
            .flat_map(|p| children(lib, Some(p)))
            .map(|d| d.id.as_str())
            .filter(|d| seen.insert(d))
            .collect();
    }
    levels
}

/// The level a page of `parent` would be at: 1 at the top.
pub(crate) fn level_under(lib: &Library, parent: Option<&str>) -> usize {
    parent.map_or(1, |p| ancestors(lib, p).len() + 2)
}

/// The order that puts a new doc last among `parent`'s pages.
pub(crate) fn last(lib: &Library, parent: Option<&str>) -> f64 {
    children(lib, parent).last().map_or(1.0, |d| d.order + 1.0)
}

/// Between `lo` and `hi`, when there is room.
fn between(lo: f64, hi: f64) -> Option<f64> {
    let mid = lo + (hi - lo) / 2.0;
    (mid.total_cmp(&lo) == Ordering::Greater && mid.total_cmp(&hi) == Ordering::Less).then_some(mid)
}

/// The order of the `n`th sibling (0 first) when siblings are numbered
/// afresh: 2, 4, 6…
fn spaced(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX)) * 2.0 + 2.0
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
        let deepest = level_under(self.lib, parent.as_deref()) + height(self.lib, &id) - 1;
        if deepest > MAX_DEPTH {
            return invalid(format!(
                "a tree is at most {MAX_DEPTH} levels deep; there it would be {deepest}"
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
        let moved = self.doc(&id);
        moved.parent = parent;
        moved.order = order;
        self.changed(&id);
        done(&self.lib.docs[&id], Outcome::Done)
    }

    /// The order for position `at` among `siblings` (in order), renumbering
    /// them when their neighbours are too close to split.
    fn slot(&mut self, siblings: &[String], at: usize) -> f64 {
        let order = |step: &Self, i: usize| step.lib.docs[&siblings[i]].order;
        let found = match (at.checked_sub(1), siblings.get(at)) {
            (None, None) => Some(1.0),
            (Some(lo), None) => Some(order(self, lo) + 1.0),
            (None, Some(_)) => Some(order(self, at) - 1.0),
            (Some(lo), Some(_)) => between(order(self, lo), order(self, at)),
        };
        if let Some(found) = found {
            return found;
        }
        self.renumber(siblings);
        // Between the one before (at - 1) and the one at `at`.
        spaced(at) - 1.0
    }

    /// Number `siblings` afresh, in their order: 2, 4, 6…
    fn renumber(&mut self, siblings: &[String]) {
        for (i, sibling) in siblings.iter().enumerate() {
            let want = spaced(i);
            if self.lib.docs[sibling].order.total_cmp(&want) != Ordering::Equal {
                self.doc(sibling).order = want;
                self.changed(sibling);
            }
        }
    }

    /// Before `id` is deleted: its pages move up into its place, in their
    /// order, and the siblings there are numbered afresh.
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
        let mut siblings: Vec<String> = children(self.lib, parent.as_deref())
            .into_iter()
            .map(|d| d.id.clone())
            .collect();
        let at = siblings
            .iter()
            .position(|s| s == id)
            .unwrap_or(siblings.len());
        siblings.splice(at..(at + 1).min(siblings.len()), pages.iter().cloned());
        for page in &pages {
            self.doc(page).parent.clone_from(&parent);
            self.changed(page);
        }
        self.renumber(&siblings);
    }
}
