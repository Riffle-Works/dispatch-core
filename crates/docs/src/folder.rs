//! Docs kept as Markdown files in a folder of a repo.
//!
//! A project may keep its team docs in a folder (`docs/`) instead of the
//! core. Each `.md` file is one doc; `guide.md` and the folder `guide/` beside
//! it are a doc and its pages. A folder with no file of its own takes its
//! `README.md` or `index.md` as its page, or shows as an empty page whose file
//! is not written yet. A doc's title is its first heading, else its file name.
//!
//! The core keeps a library mirroring the folder, so revisions, review and
//! proposals work as they do for docs it stores. [`reconcile`] brings that
//! library up to what the files hold; everything here is pure: the caller
//! reads and writes the files.

use std::collections::{BTreeMap, BTreeSet};

use sequence::Stamp;

use crate::model::{
    Cause, Doc, Revision, Scope, Status, TITLE_BYTES, cut, hash, normalize, slug_of,
};
use crate::rules::{Event, Library, mint};
use crate::sections::outline;

/// How a doc's origin names its file: `file:docs/guide.md`.
pub const ORIGIN: &str = "file:";

/// The author of a revision read from the folder.
pub const OUTSIDE: &str = "repo";

/// The note on a revision read from a file changed outside Dispatch.
pub const CHANGED: &str = "Changed outside Dispatch";

/// A file read from the folder: its path relative to the folder, with `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub body: String,
}

/// One doc as the folder lays it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The file, relative to the folder.
    pub path: String,
    /// What names it in the tree: `guide` for `guide.md` and for
    /// `guide/README.md`.
    pub key: String,
    /// Its parent's key; none at the top.
    pub parent: Option<String>,
    pub title: String,
    pub body: String,
    /// False for a folder with no page of its own: its file is not written.
    pub written: bool,
}

/// The origin a doc read from `path` carries.
pub fn origin(path: &str) -> String {
    format!("{ORIGIN}{path}")
}

/// The file a doc mirrors, if it came from a folder.
pub fn path_of(doc: &Doc) -> Option<&str> {
    doc.origin.as_deref()?.strip_prefix(ORIGIN)
}

/// Whether a file name is one the folder holds docs in: Markdown, not hidden.
pub fn wanted(name: &str) -> bool {
    !name.starts_with('.')
        && std::path::Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Whether a file is its folder's own page: `README.md` or `index.md` below
/// the top.
fn folder_page(path: &str) -> Option<&str> {
    let (dir, name) = path.rsplit_once('/')?;
    let lower = name.to_ascii_lowercase();
    (lower == "readme.md" || lower == "index.md").then_some(dir)
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

fn dir_of(key: &str) -> Option<&str> {
    key.rsplit_once('/').map(|(d, _)| d)
}

/// A doc's title: its first heading, else its file name (`getting-started`
/// reads `Getting started`; a folder's page reads as the folder).
pub fn title_of(path: &str, body: &str) -> String {
    if let Some(s) = outline(body).into_iter().find(|s| s.level > 0) {
        let heading = cut(s.heading.trim(), TITLE_BYTES).trim();
        if !heading.is_empty() {
            return heading.to_owned();
        }
    }
    let name = folder_page(path).map_or_else(|| stem(path), stem);
    let words = name.replace(['-', '_'], " ");
    let mut chars = words.trim().chars();
    let title: String = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => "Untitled".into(),
    };
    cut(&title, TITLE_BYTES).to_owned()
}

/// A body whose first heading is `# title`: the first line's heading is
/// replaced when it is one, else the heading goes on top.
pub fn with_title(body: &str, title: &str) -> String {
    let first = body.lines().next().unwrap_or("");
    let hashes = first.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && first[hashes..].starts_with(' ') {
        let rest = body.split_once('\n').map_or("", |(_, r)| r);
        return format!("# {title}\n{rest}");
    }
    if body.is_empty() {
        format!("# {title}\n")
    } else {
        format!("# {title}\n\n{body}")
    }
}

/// The docs a folder's files make, parents before their pages, each folder
/// without a page of its own given an unwritten one.
pub fn layout(files: &[File]) -> Vec<Entry> {
    let paths: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut by_key: BTreeMap<String, Entry> = BTreeMap::new();
    let mut sorted: Vec<&File> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for file in sorted {
        let plain = file.path.rsplit_once('.').map_or(&*file.path, |(s, _)| s);
        // `guide/README.md` speaks for `guide` unless `guide.md` does.
        let key = match folder_page(&file.path) {
            Some(dir) if !paths.contains(format!("{dir}.md").as_str()) => dir.to_owned(),
            _ => plain.to_owned(),
        };
        if by_key.contains_key(&key) {
            continue;
        }
        let body = normalize(&file.body);
        by_key.insert(
            key.clone(),
            Entry {
                title: title_of(&file.path, &body),
                path: file.path.clone(),
                parent: dir_of(&key).map(str::to_owned),
                key,
                body,
                written: true,
            },
        );
    }
    let wanted: Vec<String> = by_key.values().filter_map(|e| e.parent.clone()).collect();
    for mut key in wanted {
        while !by_key.contains_key(&key) {
            let path = format!("{key}/README.md");
            let parent = dir_of(&key).map(str::to_owned);
            by_key.insert(
                key.clone(),
                Entry {
                    title: title_of(&path, ""),
                    path,
                    key: key.clone(),
                    parent: parent.clone(),
                    body: String::new(),
                    written: false,
                },
            );
            match parent {
                Some(p) => key = p,
                None => break,
            }
        }
    }
    by_key.into_values().collect()
}

/// Where a new page of `parent` (or a new top doc) is written.
pub fn new_path(parent: Option<&Doc>, slug: &str) -> String {
    let dir = parent.and_then(path_of).map(|p| {
        folder_page(p).map_or_else(
            || p.rsplit_once('.').map_or(p, |(s, _)| s).to_owned(),
            str::to_owned,
        )
    });
    match dir {
        Some(d) => format!("{d}/{slug}.md"),
        None => format!("{slug}.md"),
    }
}

/// Check a folder named for docs: relative to the repo, with `/`, no empty,
/// `.` or `..` parts, and not a tool's own folder.
pub fn check_folder(path: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("`{path}` cannot hold docs: {why}"));
    if path.is_empty() || path.len() > 512 {
        return refuse("a folder is 1 to 512 bytes");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return refuse("a folder is relative to the repo, with `/`");
    }
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return refuse("a folder has no empty, `.` or `..` parts");
    }
    if parts.contains(&".git") {
        return refuse("that folder belongs to git");
    }
    Ok(())
}

/// Bring a library up to what the folder holds: a file new to it becomes a
/// doc, a changed file a `sync` revision by [`OUTSIDE`], a file gone takes
/// its doc with it, and every doc's place follows the folders. Docs not
/// from the folder are left alone.
///
/// Text found on disk was not written through Dispatch, so nobody here has
/// reviewed it: a changed file's revision, and a file new to the folder, are
/// unreviewed until a person marks them reviewed. Only the first read, the
/// folder a person just chose, is taken as it is.
pub fn reconcile(lib: &mut Library, entries: &[Entry], stamp: &Stamp) -> Vec<Event> {
    let mut events = Vec::new();
    let first = !lib.docs.values().any(|d| path_of(d).is_some());
    let present: BTreeSet<String> = entries.iter().map(|e| origin(&e.path)).collect();
    let gone: Vec<String> = lib
        .docs
        .values()
        .filter(|d| path_of(d).is_some() && !present.contains(d.origin.as_deref().unwrap_or("")))
        .map(|d| d.id.clone())
        .collect();
    for id in gone {
        lib.docs.remove(&id);
        lib.slugs.retain(|_, v| *v != id);
        events.push(Event::Removed { doc: id });
    }
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    let mut seen: BTreeMap<Option<String>, f64> = BTreeMap::new();
    for entry in entries {
        let parent = entry.parent.as_deref().and_then(|k| ids.get(k).cloned());
        let order = seen.entry(parent.clone()).or_insert(0.0);
        *order += 1.0;
        let order = *order;
        let found = lib
            .docs
            .values()
            .find(|d| path_of(d) == Some(entry.path.as_str()))
            .map(|d| d.id.clone());
        let id = if let Some(id) = found {
            if update(lib, &id, entry, (parent, order), stamp) {
                events.push(Event::Changed { doc: id.clone() });
            }
            id
        } else {
            let id = add(lib, entry, (parent, order), stamp, !first);
            events.push(Event::Changed { doc: id.clone() });
            id
        };
        ids.insert(&entry.key, id);
    }
    events
}

fn update(
    lib: &mut Library,
    id: &str,
    entry: &Entry,
    (parent, order): (Option<String>, f64),
    stamp: &Stamp,
) -> bool {
    let doc = lib.docs.get_mut(id).expect("found above");
    let mut changed = false;
    if doc.parent != parent || (doc.order - order).abs() > f64::EPSILON {
        doc.parent = parent;
        doc.order = order;
        changed = true;
    }
    let head = doc.head();
    if head.body != entry.body || head.title != entry.title {
        let rev = Revision {
            n: head.n + 1,
            id: mint("rev", &stamp.cid, &format!("{id}/sync")),
            parents: vec![head.id.clone()],
            title: entry.title.clone(),
            body: entry.body.clone(),
            author: stamp.actor.clone(),
            cause: Cause::Sync,
            summary: CHANGED.into(),
            hash: hash(&entry.body),
            at_ms: stamp.at_ms,
            unreviewed: true,
        };
        doc.revisions.push(rev);
        doc.updated_by.clone_from(&stamp.actor);
        doc.updated_ms = stamp.at_ms;
        changed = true;
    }
    changed
}

fn add(
    lib: &mut Library,
    entry: &Entry,
    (parent, order): (Option<String>, f64),
    stamp: &Stamp,
    unreviewed: bool,
) -> String {
    let base = slug_of(&entry.key);
    let mut slug = base.clone();
    let mut n = 1;
    while lib.slugs.contains_key(&slug) {
        n += 1;
        slug = format!("{base}-{n}");
    }
    let mut id = mint("doc", &stamp.cid, &entry.path);
    let mut attempt = 0;
    while lib.docs.contains_key(&id) || lib.deleted.contains(&id) {
        attempt += 1;
        id = mint("doc", &stamp.cid, &format!("{}/{attempt}", entry.path));
    }
    let first = Revision {
        n: 1,
        id: mint("rev", &stamp.cid, &id),
        parents: Vec::new(),
        title: entry.title.clone(),
        body: entry.body.clone(),
        author: stamp.actor.clone(),
        cause: Cause::Sync,
        summary: if unreviewed {
            CHANGED
        } else {
            "Found in the folder"
        }
        .into(),
        hash: hash(&entry.body),
        at_ms: stamp.at_ms,
        unreviewed,
    };
    let doc = Doc {
        id: id.clone(),
        slug: slug.clone(),
        scope: Scope::Team,
        status: Status::Draft,
        archived_from: None,
        revisions: vec![first],
        reviewed: BTreeSet::new(),
        links: Vec::new(),
        attachments: BTreeMap::new(),
        proposals: BTreeMap::new(),
        origin: Some(origin(&entry.path)),
        parent,
        order,
        created_by: stamp.actor.clone(),
        created_ms: stamp.at_ms,
        updated_by: stamp.actor.clone(),
        updated_ms: stamp.at_ms,
    };
    lib.docs.insert(id.clone(), doc);
    lib.slugs.insert(slug, id.clone());
    id
}

/// Make a doc's head body carry its title as its first heading, when the
/// title would not read back from the file otherwise. Returns whether the
/// head changed; a write calls this before the file is written.
pub fn settle(doc: &mut Doc) -> bool {
    let Some(path) = path_of(doc).map(str::to_owned) else {
        return false;
    };
    let rev = doc.revisions.last_mut().expect("a doc has a revision");
    if title_of(&path, &rev.body) == rev.title {
        return false;
    }
    rev.body = with_title(&rev.body, &rev.title);
    rev.hash = hash(&rev.body);
    true
}

/// A file an export would write: the doc it holds, where, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub doc: String,
    pub path: String,
    pub text: String,
}

/// The files a library's docs become in a folder, parents first: each page
/// in its parent's folder, archived docs left out (their pages in their place), each
/// text carrying its doc's title as its first heading when it would not
/// read back otherwise.
pub fn export(lib: &Library) -> Vec<Export> {
    let keep = |d: &Doc| d.status != Status::Archived;
    let mut out = Vec::new();
    place(lib, &crate::tree::tree(lib, &keep), "", &mut out);
    out
}

fn place(lib: &Library, nodes: &[crate::tree::Node], dir: &str, out: &mut Vec<Export>) {
    for node in nodes {
        let Some(doc) = lib.docs.get(&node.id) else {
            continue;
        };
        let path = if dir.is_empty() {
            format!("{}.md", doc.slug)
        } else {
            format!("{dir}/{}.md", doc.slug)
        };
        let head = doc.head();
        let text = if title_of(&path, &head.body) == head.title {
            head.body.clone()
        } else {
            with_title(&head.body, &head.title)
        };
        let pages = path.trim_end_matches(".md").to_owned();
        out.push(Export {
            doc: doc.id.clone(),
            path,
            text,
        });
        place(lib, &node.children, &pages, out);
    }
}
