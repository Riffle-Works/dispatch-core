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

/// A title: one line, at most 200 bytes, no control characters but tab.
pub fn check_title(title: &str) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("a doc needs a title".into());
    }
    if title.len() > TITLE_BYTES {
        return Err(format!("a title is at most {TITLE_BYTES} bytes"));
    }
    if title.chars().any(|c| c.is_control() && c != '\t') {
        return Err("a title is one line, without control characters".into());
    }
    Ok(title.to_owned())
}

/// A slug: `^[a-z0-9][a-z0-9-]*$`, at most 64 characters, not reserved and
/// not shaped like an id.
pub fn check_slug(slug: &str) -> Result<(), String> {
    let well_formed = slug
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !well_formed || slug.len() > SLUG_CHARS {
        return Err(format!(
            "`{slug}` is not a slug: lowercase letters, digits and `-`, at most {SLUG_CHARS}"
        ));
    }
    if slug.starts_with("doc-") || slug.starts_with("rev-") {
        return Err(format!("`{slug}` looks like an id; pick another slug"));
    }
    if RESERVED_SLUGS.contains(&slug) {
        return Err(format!("`{slug}` is reserved"));
    }
    Ok(())
}

/// A body: at most 768 KiB, no NUL.
pub fn check_body(body: &str) -> Result<(), String> {
    if body.len() > BODY_BYTES {
        return Err(format!(
            "a body is at most {BODY_BYTES} bytes; this one is {}",
            body.len()
        ));
    }
    if body.contains('\0') {
        return Err("a body may not hold NUL".into());
    }
    Ok(())
}

/// The slug a title gives: lowercase, runs of anything else become `-`,
/// cut at 64 on a `-` where it can be.
pub fn slug_of(title: &str) -> String {
    let mut slug = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_matches('-').to_owned();
    if slug.len() > SLUG_CHARS {
        let cut = &slug[..SLUG_CHARS];
        slug = match cut.rfind('-') {
            Some(i) if i > 0 => cut[..i].to_owned(),
            _ => cut.to_owned(),
        };
    }
    if slug.is_empty() || check_slug(&slug).is_err() {
        let prefixed = format!("d-{slug}");
        prefixed.trim_end_matches('-').clone_into(&mut slug);
    }
    slug
}

/// A link target: `task:<id>`, `doc:<id or slug>` or `memory:<id>`.
pub fn check_target(target: &str) -> Result<(&str, &str), String> {
    match target.split_once(':') {
        Some((kind @ ("task" | "doc" | "memory"), id)) if !id.is_empty() => Ok((kind, id)),
        _ => Err(format!(
            "`{target}` is not a link target; write task:<id>, doc:<slug> or memory:<id>"
        )),
    }
}

/// The image type of `bytes`, from their first bytes only. SVG and anything
/// else is refused whatever the caller says it is.
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// Where a doc may be published in a repository: a relative `.md` path,
/// outside tool folders, never an agent instructions file.
pub fn check_publish_path(path: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("cannot publish to `{path}`: {why}"));
    let markdown = std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"));
    if !markdown || path.len() > 1024 {
        return refuse("a path ends in .md and is at most 1024 bytes");
    }
    if path.starts_with('/') || path.contains('\\') {
        return refuse("a path is relative, with `/`");
    }
    if path
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '{' | '}'))
    {
        return refuse("a path has no glob characters");
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return refuse("a path has no empty, `.` or `..` parts");
    }
    if [".git", ".dispatch", ".agents", ".claude", ".github"].contains(&parts[0]) {
        return refuse("that folder belongs to a tool");
    }
    let file = parts.last().map(|f| f.to_lowercase()).unwrap_or_default();
    if file == "agents.md" || file == "claude.md" {
        return refuse("agent instructions are not published from docs");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_come_from_titles() {
        assert_eq!(
            slug_of("Auth refactor: Plan (v2)!"),
            "auth-refactor-plan-v2"
        );
        assert_eq!(slug_of("Search"), "d-search");
        assert!(check_slug(&slug_of(&"word ".repeat(40))).is_ok());
    }

    #[test]
    fn titles_slugs_and_bodies_are_checked() {
        assert!(check_title("  ok  ").is_ok_and(|t| t == "ok"));
        assert!(check_title("two\nlines").is_err());
        assert!(check_slug("doc-1").is_err());
        assert!(check_slug("Upper").is_err());
        assert!(check_slug("index").is_err());
        assert!(check_body("a\0b").is_err());
    }

    #[test]
    fn images_are_sniffed_from_their_bytes() {
        assert_eq!(sniff_image(b"GIF89a...").map(|t| t.1), Some("gif"));
        assert_eq!(sniff_image(b"<svg xmlns=..."), None);
    }

    #[test]
    fn publish_paths_stay_out_of_tool_folders() {
        assert!(check_publish_path("docs/auth.md").is_ok());
        assert!(check_publish_path(".github/x.md").is_err());
        assert!(check_publish_path("sub/CLAUDE.md").is_err());
        assert!(check_publish_path("../x.md").is_err());
        assert!(check_publish_path("docs/*.md").is_err());
    }
}
