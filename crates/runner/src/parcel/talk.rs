//! Claude Code's own record of a conversation: where it is for a folder, and
//! what of it changes when the folder does.
//!
//! Only the folder each line says it was said in is changed. The words stay
//! as they were: what the model thought is signed, and a path changed inside
//! it would be refused. The agent is told where its files are now instead.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use super::file::{BESIDE, TALK};

/// The most of a conversation's own files (subagents, long results) to carry.
const MOST_BESIDE: u64 = 64 * 1024 * 1024;
/// Claude Code shortens a longer folder's name in a way of its own.
const LONGEST: usize = 200;

/// Where Claude Code keeps its conversations.
pub fn root() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| terminals::platform::user_home().map(|h| h.join(".claude")))
        .map(|d| d.join("projects"))
}

/// A session id: letters, digits and `-`, so it is safe as a file's name.
pub fn id_ok(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The folder Claude Code keeps `dir`'s conversations in, by name.
pub fn folder_name(dir: &str) -> Option<String> {
    let name: String = dir
        .encode_utf16()
        .map(|u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() => char::from(b),
            _ => '-',
        })
        .collect();
    (name.len() <= LONGEST).then_some(name)
}

fn find(root: &Path, dir: &str, id: &str) -> Option<PathBuf> {
    let file = format!("{id}.jsonl");
    let own = folder_name(dir).map(|n| root.join(n).join(&file));
    own.filter(|p| p.is_file()).or_else(|| {
        std::fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|d| d.path().join(&file))
            .find(|p| p.is_file())
    })
}

/// Everything of conversation `id`, had in `dir`, as a parcel's parts. None
/// when Claude Code no longer has it. `true` when its own files were too many.
pub fn collect(root: &Path, dir: &str, id: &str) -> Option<(BTreeMap<String, Vec<u8>>, bool)> {
    if !id_ok(id) {
        return None;
    }
    let file = find(root, dir, id)?;
    let mut parts = BTreeMap::from([(TALK.to_owned(), std::fs::read(&file).ok()?)]);
    let beside = file.with_extension("");
    let (mut stack, mut files, mut bytes) = (vec![beside.clone()], Vec::new(), 0);
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                stack.push(e.path());
            } else if kind.is_file() {
                bytes += e.metadata().map_or(0, |m| m.len());
                files.push(e.path());
            }
        }
    }
    if bytes > MOST_BESIDE {
        return Some((parts, true));
    }
    for path in files {
        let Ok(rel) = path.strip_prefix(&beside) else {
            continue;
        };
        let name: Vec<_> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect();
        if let Ok(read) = std::fs::read(&path) {
            parts.insert(format!("{BESIDE}{}", name.join("/")), read);
        }
    }
    Some((parts, false))
}

/// `text` with every line's `cwd` inside `from` put at the same place in
/// `to`. A line that says nothing of it stays as it is, byte for byte.
pub fn moved(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        match moved_line(line, from, to) {
            Some(new) => {
                out.push_str(&new);
                out.push('\n');
            }
            None => out.push_str(line),
        }
    }
    out
}

fn moved_line(line: &str, from: &str, to: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let was = value.get("cwd")?.as_str()?;
    let rest = was.strip_prefix(from)?;
    if !rest.is_empty() && !rest.starts_with(['/', '\\']) {
        return None;
    }
    let sep = if to.contains('\\') { "\\" } else { "/" };
    let now = format!("{to}{}", rest.replace(['/', '\\'], sep));
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_default();
    // In place, so nothing else of the line changes, not even its order.
    let (old, new) = (
        format!("\"cwd\":{}", quoted(was)),
        format!("\"cwd\":{}", quoted(&now)),
    );
    let mut fresh = value.clone();
    fresh["cwd"] = now.into();
    // The same words may also be inside what was said: only a change that
    // leaves exactly the field changed counts.
    line.match_indices(&old)
        .map(|(at, _)| {
            format!("{}{new}{}", &line[..at], &line[at + old.len()..])
                .trim_end_matches(['\n', '\r'])
                .to_owned()
        })
        .find(|l| serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| v == fresh))
}

/// A part's path beside the conversation, when it stays inside there.
pub fn beside(name: &str) -> Option<PathBuf> {
    let rel = name.strip_prefix(BESIDE)?;
    let path = PathBuf::from(rel);
    let plain = !rel.is_empty()
        && !rel.contains(['\\', ':', '\0'])
        && path.components().all(|c| matches!(c, Component::Normal(_)));
    plain.then_some(path)
}

/// Put the conversation where Claude Code looks for it from `to`. Whether it
/// could: not for a folder whose name it would shorten.
pub fn put(
    root: &Path,
    parts: &BTreeMap<String, Vec<u8>>,
    id: &str,
    from: &str,
    to: &str,
) -> std::io::Result<bool> {
    let (Some(talk), Some(name), true) = (parts.get(TALK), folder_name(to), id_ok(id)) else {
        return Ok(false);
    };
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    let text = String::from_utf8_lossy(talk);
    std::fs::write(dir.join(format!("{id}.jsonl")), moved(&text, from, to))?;
    for (name, bytes) in parts {
        let Some(rel) = beside(name) else { continue };
        let at = dir.join(id).join(rel);
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(at, bytes)?;
    }
    Ok(true)
}
