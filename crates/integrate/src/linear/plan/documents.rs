//! The document half of the plan: each Linear document becomes a team doc,
//! a page of the doc its parent document became, linked as context to the
//! task its project or initiative became. A doc remembers its document in
//! its origin (`linear-document:<id>`), so one already here is never made
//! again.
//!
//! Documents come parents first, siblings in Linear's order, so each page
//! is made after its parent and goes last among the pages made so far.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Serialize;

use super::issues::initiative_external;
use super::{Have, Plan, Step};
use crate::linear::export::{Document, Export};

/// A doc's origin for a Linear document.
pub fn origin_of(document: &str) -> String {
    format!("linear-document:{document}")
}

/// One Linear document, as a dry run lists it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocLine {
    pub id: String,
    pub title: String,
    /// 0 at the top, 1 for a page, and so on.
    pub depth: usize,
    /// What it is on in Linear: `team`, `cycle:<n>`, `project:<id>` or
    /// `initiative:<id>`; a page shows its own, often none.
    pub container: Option<String>,
    /// The tasks it will be linked to, `task:<id>`.
    pub links: Vec<String>,
    /// A doc already holds it.
    pub present: bool,
}

/// One document in order: its depth and the parent it goes under.
type Placed<'a> = (&'a Document, usize, Option<&'a str>);

/// Documents parents first, each level in Linear's order. A document whose
/// parent is not in the export is at the top; one caught in a loop of
/// parents comes last, at the top.
pub(crate) fn ordered(docs: &[Document]) -> Vec<Placed<'_>> {
    let ids: BTreeSet<&str> = docs.iter().map(|d| d.id.as_str()).collect();
    let mut kids: BTreeMap<Option<&str>, Vec<&Document>> = BTreeMap::new();
    for d in docs {
        let parent = d
            .parent
            .as_deref()
            .filter(|p| ids.contains(p) && *p != d.id);
        kids.entry(parent).or_default().push(d);
    }
    for list in kids.values_mut() {
        list.sort_by(|a, b| a.sort_order.total_cmp(&b.sort_order).then(a.id.cmp(&b.id)));
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    walk(&kids, None, 0, &mut seen, &mut out);
    for d in docs {
        if seen.insert(d.id.as_str()) {
            out.push((d, 0, None));
            walk(&kids, Some(&d.id), 1, &mut seen, &mut out);
        }
    }
    out
}

/// The pages of `at`, each followed by its own, from `depth` down.
fn walk<'a>(
    kids: &BTreeMap<Option<&'a str>, Vec<&'a Document>>,
    at: Option<&'a str>,
    depth: usize,
    seen: &mut BTreeSet<&'a str>,
    out: &mut Vec<Placed<'a>>,
) {
    for d in kids.get(&at).into_iter().flatten() {
        if seen.insert(d.id.as_str()) {
            out.push((d, depth, at));
            walk(kids, Some(&d.id), depth + 1, seen, out);
        }
    }
}

fn container(d: &Document) -> Option<String> {
    if let Some(p) = &d.project {
        return Some(format!("project:{p}"));
    }
    if let Some(i) = &d.initiative {
        return Some(format!("initiative:{i}"));
    }
    if let Some(n) = d.cycle {
        return Some(format!("cycle:{n}"));
    }
    d.team.as_ref().map(|_| "team".to_owned())
}

/// The tasks a document links to: its project's, or its initiative's
/// (made by this plan when not here yet).
fn links(export: &Export, have: &Have, d: &Document) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = d
        .project
        .as_ref()
        .and_then(|p| have.task_by_external(&format!("linear-project:{p}")))
    {
        out.push(format!("task:{}", t.id));
    }
    if let Some(i) = &d.initiative {
        match have.task_by_external(&initiative_external(i)) {
            Some(t) => out.push(format!("task:{}", t.id)),
            None if export.initiatives.iter().any(|x| x.id == *i) => {
                out.push(format!(
                    "task:{}",
                    export.task_of(&format!("initiative-{i}"))
                ));
            }
            None => {}
        }
    }
    out
}

pub(super) fn plan(export: &Export, have: &Have, out: &mut Plan) {
    let present: BTreeSet<&str> = have
        .docs
        .iter()
        .filter_map(|d| d.origin.as_deref())
        .collect();
    let mut planned = 0;
    for (d, depth, parent) in ordered(&export.documents) {
        let here = present.contains(origin_of(&d.id).as_str());
        let links = links(export, have, d);
        out.documents.push(DocLine {
            id: d.id.clone(),
            title: d.title.clone(),
            depth,
            container: container(d),
            links: links.clone(),
            present: here,
        });
        if here {
            continue;
        }
        planned += 1;
        out.steps.push(Step::Doc {
            id: d.id.clone(),
            title: if d.title.trim().is_empty() {
                "Untitled".into()
            } else {
                d.title.clone()
            },
            body: d.content.clone(),
            parent: parent.map(str::to_owned),
            links,
        });
    }
    out.count(
        "documents",
        export.documents.len(),
        export.documents.len() - planned,
        planned,
    );
}
