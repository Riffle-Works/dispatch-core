//! The team's documents, for an import: read from the workspace, then kept
//! to those of this team (see [`scope_documents`]).

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{Document, Export, opt, text};
use crate::http::Http;
use crate::linear::Linear;

/// Documents per page: kept small because each carries its content.
const DOCUMENT_PAGE: usize = 50;
const DOCUMENT: &str = "id title content url sortOrder subDocumentSortOrder parentDocument { id } project { id } initiative { id } team { id } cycle { number team { id } }";

/// A document node as the export holds it.
pub fn document(n: &Value) -> Document {
    let parent = opt(&n["parentDocument"]["id"]);
    let sort = if parent.is_some() {
        n["subDocumentSortOrder"].as_f64()
    } else {
        None
    };
    Document {
        id: text(&n["id"]),
        title: text(&n["title"]),
        content: n["content"].as_str().unwrap_or("").trim_end().to_owned(),
        url: text(&n["url"]),
        parent,
        sort_order: sort.or_else(|| n["sortOrder"].as_f64()).unwrap_or(0.0),
        project: opt(&n["project"]["id"]),
        initiative: opt(&n["initiative"]["id"]),
        team: opt(&n["team"]["id"]).or_else(|| opt(&n["cycle"]["team"]["id"])),
        cycle: n["cycle"]["number"].as_u64(),
    }
}

impl<H: Http> Linear<H> {
    /// Every document the workspace shows, kept to the team's. A workspace
    /// whose API cannot list them leaves the list empty and says so in
    /// `truncated`, rather than failing the import.
    pub(crate) fn documents(&self, out: &mut Export) {
        match self.every("", &["documents"], DOCUMENT, DOCUMENT_PAGE, &json!({})) {
            Ok(nodes) => {
                out.documents = nodes.iter().map(document).collect();
                scope_documents(out);
            }
            Err(e) => out
                .truncated
                .push(format!("documents (not read: {})", e.message)),
        }
    }
}

/// Documents are the workspace's: keep those on the team or one of its
/// cycles, on a project the team's issues are in, or on one of the team's
/// initiatives (as [`super::scope_initiatives`] kept them), and every page
/// under one kept. Call it after the initiatives are scoped.
pub fn scope_documents(out: &mut Export) {
    let projects: BTreeSet<&str> = out
        .issues
        .iter()
        .filter_map(|i| i.project.as_deref())
        .chain(
            out.initiatives
                .iter()
                .flat_map(|i| i.projects.iter().map(String::as_str)),
        )
        .collect();
    let initiatives: BTreeSet<&str> = out.initiatives.iter().map(|i| i.id.as_str()).collect();
    let ours = |d: &Document| {
        d.team.as_deref() == Some(out.team_id.as_str()) && !out.team_id.is_empty()
            || d.project.as_deref().is_some_and(|p| projects.contains(p))
            || d.initiative
                .as_deref()
                .is_some_and(|i| initiatives.contains(i))
    };
    let mut kept: BTreeSet<String> = out
        .documents
        .iter()
        .filter(|d| ours(d))
        .map(|d| d.id.clone())
        .collect();
    // Pages of a kept document, however deep.
    loop {
        let more: Vec<String> = out
            .documents
            .iter()
            .filter(|d| !kept.contains(&d.id))
            .filter(|d| d.parent.as_ref().is_some_and(|p| kept.contains(p)))
            .map(|d| d.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        kept.extend(more);
    }
    out.documents.retain(|d| kept.contains(&d.id));
}
