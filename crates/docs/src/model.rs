//! What a doc is: its revisions, links, attachments and proposals, and the
//! checks a value must pass before it is admitted.
//!
//! Ported from the old daemon's docs (`packages/core/src/docs.ts`). A doc's
//! revisions are numbered from 1; a proposal is a revision with no number
//! until a person approves it.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Limits, in bytes unless named otherwise. The old daemon's `DOCS_LIMITS`.
pub const TITLE_BYTES: usize = 200;
pub const SLUG_CHARS: usize = 64;
pub const BODY_BYTES: usize = 768 * 1024;
pub const SUMMARY_BYTES: usize = 200;
pub const LINKS_PER_DOC: usize = 200;
pub const OPS_PER_CALL: usize = 50;
pub const IMAGE_BYTES: u64 = 25 * 1024 * 1024;
pub const IMAGES_PER_DOC: usize = 200;
pub const IMAGE_BYTES_PER_DOC: u64 = 256 * 1024 * 1024;

/// Slugs a doc may not take, because they name other things.
pub const RESERVED_SLUGS: &[&str] = &["search", "index", "links", "proposals", "imports", "health"];

/// Who a doc belongs to. Team docs travel in the project's line; personal
/// docs stay in this machine's database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Team,
    Personal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Draft,
    Accepted,
    Archived,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Accepted => "accepted",
            Status::Archived => "archived",
        }
    }
}

/// Why a revision was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Cause {
    Create,
    Save,
    Edit,
    Merge,
    Revert,
    Import,
    Restore,
    Proposal,
    Approve,
    Sync,
}

/// One version of a doc's title and body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    /// 1, 2, 3… on this doc. Proposals keep theirs in `Proposal`.
    pub n: u32,
    pub id: String,
    /// The revision ids this one was made from: none for the first, two for
    /// a merge or an approval.
    pub parents: Vec<String>,
    pub title: String,
    pub body: String,
    pub author: String,
    pub cause: Cause,
    /// One line, at most 200 bytes.
    pub summary: String,
    /// SHA-256 of the body, hex.
    pub hash: String,
    pub at_ms: i64,
    /// Set when the revision carries agent text no person has reviewed.
    pub unreviewed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Rel {
    /// The document a task implements. At most one per task.
    Spec,
    Plan,
    Context,
}

impl Rel {
    pub fn word(self) -> &'static str {
        match self {
            Rel::Spec => "spec",
            Rel::Plan => "plan",
            Rel::Context => "context",
        }
    }
}

/// A link from a doc to a task, another doc or a memory entry. The target is
/// written `type:id`, such as `task:t-1a2b3c4d`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub target: String,
    pub rel: Rel,
    pub by: String,
    pub at_ms: i64,
}

/// An image a doc's body refers to as `asset:<name>`. The bytes live beside
/// the line, named by their hash; the line records only this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// `<sha256 hex>.<png|jpg|gif|webp>`.
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    pub by: String,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProposalState {
    Open,
    Approved,
    Rejected,
    Withdrawn,
    Failed,
}

/// A change to an accepted doc from someone who may not change it directly.
/// It is not part of the doc until a person approves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: String,
    /// The head it was made against: its number and body.
    pub base: u32,
    pub title: String,
    pub body: String,
    pub author: String,
    pub state: ProposalState,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
    /// The approval's revision number.
    pub result: Option<u32>,
    pub unreviewed: bool,
    pub created_ms: i64,
    pub decided_ms: Option<i64>,
}

/// One doc and its whole history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Doc {
    pub id: String,
    pub slug: String,
    pub scope: Scope,
    pub status: Status,
    pub archived_from: Option<Status>,
    /// Oldest first; revision `n` is at index `n - 1`.
    pub revisions: Vec<Revision>,
    /// Revision numbers a person marked reviewed.
    pub reviewed: BTreeSet<u32>,
    pub links: Vec<Link>,
    pub attachments: BTreeMap<String, Attachment>,
    pub proposals: BTreeMap<String, Proposal>,
    /// Where it came from: `import:<path>`, `memory:<id>`, `promoted:<id>`.
    pub origin: Option<String>,
    /// The doc this one is a page of, by id, in the same library; none for
    /// a doc at the top.
    #[serde(default)]
    pub parent: Option<String>,
    /// Its place among its siblings: lower comes first.
    #[serde(default)]
    pub order: f64,
    pub created_by: String,
    pub created_ms: i64,
    pub updated_by: String,
    pub updated_ms: i64,
}

impl Doc {
    pub fn head(&self) -> &Revision {
        self.revisions.last().expect("a doc has a revision")
    }

    pub fn revision(&self, n: u32) -> Option<&Revision> {
        let i = usize::try_from(n).ok()?.checked_sub(1)?;
        self.revisions.get(i)
    }

    /// A revision by number, or a proposal or revision by id.
    pub fn find(&self, id: &str) -> Option<(&str, &str, Option<u32>)> {
        if let Some(r) = self.revisions.iter().find(|r| r.id == id) {
            return Some((&r.title, &r.body, Some(r.n)));
        }
        self.proposals
            .get(id)
            .map(|p| (p.title.as_str(), p.body.as_str(), None))
    }

    /// Whether a revision carries unreviewed text forward.
    pub fn carries(&self, n: u32) -> bool {
        self.revision(n)
            .is_some_and(|r| r.unreviewed && !self.reviewed.contains(&n))
    }

    /// The doc holds agent text no person has reviewed.
    pub fn unreviewed(&self) -> bool {
        self.carries(self.head().n)
    }

    /// The doc's head holds unresolved merge markers.
    pub fn conflicted(&self) -> bool {
        has_markers(&self.head().body)
    }

    /// The open proposal an author has on this doc.
    pub fn open_proposal(&self, author: &str) -> Option<&Proposal> {
        self.proposals
            .values()
            .find(|p| p.author == author && p.state == ProposalState::Open)
    }

    /// The handle a person writes: a personal doc's slug starts with `~`.
    pub fn handle(&self) -> String {
        match self.scope {
            Scope::Team => self.slug.clone(),
            Scope::Personal => format!("~{}", self.slug),
        }
    }
}

/// Whether text holds the markers an unresolved merge leaves.
pub fn has_markers(body: &str) -> bool {
    body.lines()
        .any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> "))
}

/// SHA-256 of a body, hex.
pub fn hash(body: &str) -> String {
    hex(&Sha256::digest(body.as_bytes()))
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Line endings folded to `\n` and a leading byte-order mark dropped, as
/// every write does.
pub fn normalize(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The longest prefix of `text` that fits in `max` bytes, on a character
/// boundary.
pub fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub use crate::checks::{
    check_body, check_publish_path, check_slug, check_target, check_title, slug_of, sniff_image,
};
