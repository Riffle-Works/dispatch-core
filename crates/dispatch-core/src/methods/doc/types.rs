//! The doc methods' params, results and events.

use docs::model::{Attachment, Cause, Link, ProposalState};
use docs::ops::DocOp;
use docs::rules::{NewLink, Outcome, Since};
use docs::sections::Section;
use docs::{Doc, Rel, Scope, Status};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A doc as lists and events show it: no bodies.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocSummary {
    pub project: String,
    pub id: String,
    pub slug: String,
    /// What a person writes: the slug, or `~slug` for a personal doc.
    pub handle: String,
    pub title: String,
    pub scope: Scope,
    pub status: Status,
    /// The head revision's number.
    pub rev: u32,
    pub bytes: usize,
    /// It holds agent text no person has reviewed.
    pub unreviewed: bool,
    /// Its head holds unresolved merge markers.
    pub conflicted: bool,
    pub links: Vec<Link>,
    pub open_proposals: usize,
    pub updated_by: String,
    pub updated_ms: i64,
    /// The id of the doc this one is a page of; null at the top.
    pub parent: Option<String>,
    /// Its place among its siblings: lower comes first.
    pub order: f64,
    /// Set when the doc is a file in the project's docs folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<DocFile>,
}

/// The file a doc in a docs folder is.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocFile {
    /// Relative to the docs folder, such as `guide/setup.md`.
    pub path: String,
    /// Git sees it changed or new: changed, not committed. Null when git was
    /// not asked or could not say.
    pub uncommitted: Option<bool>,
}

pub fn summary(project: &str, d: &Doc) -> DocSummary {
    DocSummary {
        project: project.to_owned(),
        id: d.id.clone(),
        slug: d.slug.clone(),
        handle: d.handle(),
        title: d.head().title.clone(),
        scope: d.scope,
        status: d.status,
        rev: d.head().n,
        bytes: d.head().body.len(),
        unreviewed: d.unreviewed(),
        conflicted: d.conflicted(),
        links: d.links.clone(),
        open_proposals: d
            .proposals
            .values()
            .filter(|p| p.state == ProposalState::Open)
            .count(),
        updated_by: d.updated_by.clone(),
        updated_ms: d.updated_ms,
        parent: d.parent.clone(),
        order: d.order,
        file: docs::folder::path_of(d).map(|p| DocFile {
            path: p.to_owned(),
            uncommitted: None,
        }),
    }
}

/// One revision in a doc's history.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RevisionInfo {
    pub n: u32,
    pub id: String,
    pub author: String,
    pub cause: Cause,
    pub summary: String,
    pub hash: String,
    pub at_ms: i64,
    pub unreviewed: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProposalInfo {
    pub id: String,
    pub author: String,
    pub state: ProposalState,
    /// The head it was made against.
    pub base: u32,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
    pub result: Option<u32>,
}

/// A doc read whole, or one section of it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocView {
    pub doc: DocSummary,
    /// The revision read: its number, or null for a proposal.
    pub rev: Option<u32>,
    pub title: String,
    /// The body, or the section asked for.
    pub text: String,
    pub section: Option<String>,
    pub outline: Vec<Section>,
    pub revisions: Vec<RevisionInfo>,
    pub proposals: Vec<ProposalInfo>,
    pub attachments: Vec<Attachment>,
}

/// The answer to a write.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocSaved {
    pub doc: DocSummary,
    pub outcome: Outcome,
    /// The proposal this write opened or extended.
    pub proposal: Option<String>,
    /// A merged save: the revision holding the caller's own text.
    pub mine: Option<u32>,
    /// Revisions made since the base the caller read.
    pub since: Vec<Since>,
    /// Why an approval failed.
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocList {
    pub docs: Vec<DocSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HitList {
    pub hits: Vec<docs::search::Hit>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Prompt {
    /// The `## Docs` section, or null when the task links no docs.
    pub text: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocRemoved {
    pub id: String,
}

// ---- params ----

/// Who is writing, when the caller acts for a run (`run:<id>`) or an
/// agent (`agent:<name>`). Left out, it is the caller as the core knows
/// it. A person cannot be named here.
pub type Author = Option<String>;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ListParams {
    pub project: String,
    /// Only docs linked to this task.
    pub task: Option<String>,
    pub scope: Option<Scope>,
    pub status: Option<Status>,
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GetParams {
    pub project: String,
    /// The doc's id, slug or `~slug`; `slug#anchor` reads one section.
    pub doc: String,
    /// A section: its heading, `## Heading` or `#anchor`.
    pub section: Option<String>,
    /// A revision number or id, or a proposal's id. The head by default.
    pub rev: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SearchParams {
    pub project: String,
    pub query: String,
    #[serde(default)]
    pub include_archived: bool,
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateParams {
    pub project: String,
    pub title: String,
    /// Markdown.
    pub body: String,
    /// Derived from the title when left out.
    pub slug: Option<String>,
    /// `team` (the default) travels with the project; `personal` stays on
    /// this machine.
    pub scope: Option<Scope>,
    #[serde(default)]
    pub links: Vec<NewLink>,
    /// The doc it is a page of (id or slug); it goes last among its pages.
    /// Its scope is the parent's.
    pub parent: Option<String>,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EditParams {
    pub project: String,
    pub doc: String,
    /// Section edits, applied in order, all or none.
    pub ops: Vec<DocOp>,
    /// The revision you read; changes since come back in `since`.
    pub base: Option<u32>,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SaveParams {
    pub project: String,
    pub doc: String,
    pub body: String,
    /// The revision you read. If the head moved since, your text is merged
    /// with it, or refused with the conflicting lines.
    pub base: u32,
    pub title: Option<String>,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LinkParams {
    pub project: String,
    pub doc: String,
    /// `task:<id>`, `doc:<slug>` or `memory:<id>`.
    pub target: String,
    /// `context` by default.
    pub rel: Option<Rel>,
    #[serde(default)]
    pub remove: bool,
    /// Move a task's spec from the doc that holds it.
    #[serde(default)]
    pub replace: bool,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StatusParams {
    pub project: String,
    pub doc: String,
    /// `accepted`, `draft` (reopen, or restore) or `archived`.
    pub status: Status,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DocParams {
    pub project: String,
    pub doc: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DecideParams {
    pub project: String,
    pub doc: String,
    pub proposal: String,
    /// Approve (merge it in) or reject it.
    pub approve: bool,
    pub reason: Option<String>,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RenameParams {
    pub project: String,
    pub doc: String,
    pub slug: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AttachParams {
    pub project: String,
    pub doc: String,
    /// A PNG, JPEG, GIF or WebP file. Refer to it in the body as
    /// `![alt](asset:<name>)`.
    pub file: String,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PublishParams {
    pub project: String,
    pub doc: String,
    /// Where in the repository, such as `docs/auth.md`.
    pub path: String,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PromptParams {
    pub project: String,
    pub task: String,
    /// The agent has the doc tools (the default); otherwise the spec is
    /// inlined.
    pub tools: Option<bool>,
}

// ---- events ----

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocChangedEvent {
    pub doc: DocSummary,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocRemovedEvent {
    pub project: String,
    pub id: String,
}
