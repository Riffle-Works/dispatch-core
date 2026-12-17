//! Team docs kept in a folder of a repo: reading the files, mirroring them
//! into this machine's library for the folder, and writing a new head back
//! to its file. What changes is decided by `docs::folder` and the `docs`
//! rules; this is the IO around them.
//!
//! Every read first looks at the folder again, so an edit made outside
//! Dispatch shows as a `sync` revision. Files are read without following
//! symlinks and written by renaming a fresh file over the old one, so a
//! link planted in the folder is neither read through nor written through.
//! Nothing is committed: summaries say which files git sees changed.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::Path;

use docs::folder::{self as rules, File};
use docs::{Library, Op};
use kernel::Write;
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use sequence::Stamp;
use serde::Serialize;

use super::source::Folder;
use super::types::{DocChangedEvent, DocRemovedEvent, DocSummary, summary};

/// How deep the folder is read, and how many files at most.
const DEPTH: usize = 16;
const FILES: usize = 2000;

/// A file the folder holds that is not read as a doc, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Skipped {
    /// Relative to the docs folder.
    pub path: String,
    pub why: String,
}

/// What reading the folder found.
#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<File>,
    pub skipped: Vec<Skipped>,
}

/// Read every Markdown file under `root`: hidden names and symlinks are
/// left out, as are files too big or not UTF-8 (named in `skipped`).
pub fn scan(root: &Path) -> Result<Scan, RpcError> {
    let mut scan = Scan::default();
    walk(root, "", 0, &mut scan)?;
    Ok(scan)
}

fn walk(dir: &Path, rel: &str, depth: usize, scan: &mut Scan) -> Result<(), RpcError> {
    let read = std::fs::read_dir(dir)
        .map_err(|e| RpcError::internal(format!("read {}: {e}", dir.display())))?;
    let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let skip = |scan: &mut Scan, why: &str| {
            scan.skipped.push(Skipped {
                path: path.clone(),
                why: why.into(),
            });
        };
        if meta.file_type().is_symlink() {
            if meta.is_dir() || rules::wanted(&name) || entry.path().is_dir() {
                skip(scan, "a symlink is not followed");
            }
        } else if meta.is_dir() {
            if depth + 1 >= DEPTH {
                skip(scan, "nested too deep");
            } else {
                walk(&entry.path(), &path, depth + 1, scan)?;
            }
        } else if meta.is_file() && rules::wanted(&name) {
            if scan.files.len() >= FILES {
                skip(scan, "the folder holds too many files");
            } else {
                match read_file(&entry.path()) {
                    Ok(body) => scan.files.push(File { path, body }),
                    Err(why) => skip(scan, &why),
                }
            }
        }
    }
    Ok(())
}

/// A file's text, refused when it is a symlink, too big or not UTF-8.
pub fn read_file(path: &Path) -> Result<String, String> {
    let file = crate::platform::open_no_follow(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular file".into());
    }
    let limit = docs::model::BODY_BYTES as u64;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("larger than {limit} bytes"));
    }
    String::from_utf8(bytes).map_err(|_| "not UTF-8 text".into())
}

/// Write `text` to `rel` under `root`. Every folder on the way must be a
/// real folder (made when missing); the text goes to a fresh file that is
/// renamed over the old, so a symlink at the end is replaced, not followed.
pub fn write_file(root: &Path, rel: &str, text: &str) -> Result<(), RpcError> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.starts_with('.'))
        || !rules::wanted(parts.last().copied().unwrap_or(""))
    {
        return Err(RpcError::invalid_params(format!(
            "`{rel}` is not a doc's place"
        )));
    }
    let mut dir = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        dir.push(part);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(RpcError::invalid_params(format!(
                    "{} is not a folder Dispatch writes into (a file or a symlink)",
                    dir.display()
                )));
            }
            Err(_) => std::fs::create_dir(&dir)
                .map_err(|e| RpcError::internal(format!("make {}: {e}", dir.display())))?,
        }
    }
    let name = parts[parts.len() - 1];
    let target = dir.join(name);
    let tmp = dir.join(format!(
        ".{name}.{}.tmp",
        crate::methods::task::board::random_hex()
    ));
    let wrote = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, &target));
    wrote.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        RpcError::internal(format!("write {}: {e}", target.display()))
    })
}

/// The folder's mirror, as last stored.
pub fn load(conn: &Connection, project: &str) -> Result<Library, RpcError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT library FROM folder_docs WHERE project = ?1",
            [project],
            |r| r.get(0),
        )
        .optional()?;
    text.map_or_else(
        || Ok(Library::default()),
        |t| serde_json::from_str(&t).map_err(|e| RpcError::internal(format!("folder docs: {e}"))),
    )
}

fn store(conn: &Connection, project: &str, lib: &Library) -> Result<(), RpcError> {
    let text = serde_json::to_string(lib).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT INTO folder_docs (project, library) VALUES (?1, ?2)
         ON CONFLICT (project) DO UPDATE SET library = excluded.library",
        (project, text),
    )?;
    Ok(())
}

/// The paths under the folder git sees changed or new: relative to the
/// folder. None when git could not say (not a repo, no git).
pub fn uncommitted(folder: &Folder) -> Option<BTreeSet<String>> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&folder.repo)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
        ])
        .arg(&folder.root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let prefix = format!("{}/", folder.stored.folder.trim_end_matches('/'));
    Some(
        changed_paths(&String::from_utf8_lossy(&out.stdout))
            .into_iter()
            .filter_map(|p| p.strip_prefix(&prefix).map(str::to_owned))
            .collect(),
    )
}

/// The paths `git status --porcelain=v1 -z` names, a rename by its new
/// path.
pub fn changed_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let Some(path) = record.get(3..) else {
            continue;
        };
        out.push(path.to_owned());
        if matches!(record.as_bytes().first(), Some(b'R' | b'C')) {
            records.next();
        }
    }
    out
}

/// Fill in what git says of each summary's file.
pub fn mark(folder: &Folder, summaries: &mut [DocSummary]) {
    let changed = uncommitted(folder);
    for s in summaries {
        if let Some(f) = &mut s.file {
            f.uncommitted = changed.as_ref().map(|c| c.contains(&f.path));
        }
    }
}

fn emit(
    w: &mut Write<'_>,
    folder: &Folder,
    project: &str,
    events: Vec<docs::Event>,
    lib: &Library,
) -> Result<(), RpcError> {
    for event in events {
        match event {
            docs::Event::Changed { doc } => {
                if let Some(d) = lib.docs.get(&doc) {
                    let mut s = [summary(project, d)];
                    mark(folder, &mut s);
                    let [doc] = s;
                    w.emit("doc.changed", &DocChangedEvent { doc })?;
                }
            }
            docs::Event::Removed { doc } => {
                w.emit(
                    "doc.removed",
                    &DocRemovedEvent {
                        project: project.to_owned(),
                        id: doc,
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Read the folder again and bring the mirror up to it, telling
/// subscribers what changed.
fn sync(
    w: &mut Write<'_>,
    folder: &Folder,
    project: &str,
    lib: &mut Library,
) -> Result<Vec<Skipped>, RpcError> {
    let scan = scan(&folder.root)?;
    let stamp = Stamp {
        seq: 0,
        at_ms: kernel::now_ms(),
        actor: rules::OUTSIDE.into(),
        cid: format!("sync-{}", crate::methods::task::board::random_hex()),
    };
    let events = rules::reconcile(lib, &rules::layout(&scan.files), &stamp);
    if !events.is_empty() {
        store(w.conn(), project, lib)?;
        emit(w, folder, project, events, lib)?;
    }
    Ok(scan.skipped)
}

/// Run `f` on the folder's docs as they are now.
pub fn read<T>(
    kernel: &kernel::Kernel,
    folder: &Folder,
    project: &str,
    f: impl FnOnce(&Library, &[Skipped]) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    kernel.write(|w| {
        let mut lib = load(w.conn(), project)?;
        let skipped = sync(w, folder, project, &mut lib)?;
        f(&lib, &skipped)
    })
}

/// Apply one op to the folder's docs, writing any new head to its file.
/// Moving, renaming and deleting are done to the files, in the repo.
pub fn apply(
    kernel: &kernel::Kernel,
    folder: &Folder,
    project: &str,
    stamp: &Stamp,
    op: &Op,
    known: &dyn Fn(&str, &str) -> bool,
) -> Result<docs::Ack, RpcError> {
    if matches!(op, Op::Move { .. } | Op::Rename { .. } | Op::Delete { .. }) {
        return Err(RpcError::conflict(format!(
            "this doc is a file in `{}`: move, rename or delete the file in the repo, and \
             Dispatch follows",
            folder.stored.folder
        )));
    }
    kernel.write(|w| {
        let mut lib = load(w.conn(), project)?;
        sync(w, folder, project, &mut lib)?;
        let (ack, events) = docs::apply(&mut lib, stamp, op, known);
        if events.is_empty() {
            return Ok(ack);
        }
        let touched: BTreeSet<String> = events
            .iter()
            .filter_map(|e| match e {
                docs::Event::Changed { doc } => Some(doc.clone()),
                docs::Event::Removed { .. } => None,
            })
            .collect();
        for id in touched {
            write_back(folder, &mut lib, &id)?;
        }
        store(w.conn(), project, &lib)?;
        emit(w, folder, project, events, &lib)?;
        Ok(ack)
    })
}

/// Give a doc new to the folder its file, and write its head there when the
/// file holds something else.
fn write_back(folder: &Folder, lib: &mut Library, id: &str) -> Result<(), RpcError> {
    let Some(doc) = lib.docs.get(id) else {
        return Ok(());
    };
    if rules::path_of(doc).is_none() {
        let parent = doc.parent.as_deref().and_then(|p| lib.docs.get(p));
        let path = rules::new_path(parent, &doc.slug);
        if std::fs::symlink_metadata(folder.root.join(&path)).is_ok() {
            return Err(RpcError::conflict(format!(
                "`{}` is already a file; give the doc another slug",
                folder.in_repo(&path)
            )));
        }
        let doc = lib.docs.get_mut(id).expect("found above");
        doc.origin = Some(rules::origin(&path));
    }
    let doc = lib.docs.get_mut(id).expect("found above");
    rules::settle(doc);
    let path = rules::path_of(doc).unwrap_or_default().to_owned();
    let on_disk = read_file(&folder.root.join(&path)).unwrap_or_default();
    if on_disk != doc.head().body {
        write_file(&folder.root, &path, &doc.head().body)?;
    }
    Ok(())
}

/// Give docs just written into the folder the status and links their core
/// copies had: by file, `(path, status, links)`.
pub fn adopt(
    kernel: &kernel::Kernel,
    folder: &Folder,
    project: &str,
    carry: &[(String, docs::Status, Vec<docs::model::Link>)],
) -> Result<(), RpcError> {
    kernel.write(|w| {
        let mut lib = load(w.conn(), project)?;
        sync(w, folder, project, &mut lib)?;
        let mut events = Vec::new();
        for (path, status, links) in carry {
            let Some(doc) = lib
                .docs
                .values_mut()
                .find(|d| rules::path_of(d) == Some(path.as_str()))
            else {
                continue;
            };
            doc.status = *status;
            doc.links.clone_from(links);
            events.push(docs::Event::Changed {
                doc: doc.id.clone(),
            });
        }
        if !events.is_empty() {
            store(w.conn(), project, &lib)?;
            emit(w, folder, project, events, &lib)?;
        }
        Ok(())
    })
}
