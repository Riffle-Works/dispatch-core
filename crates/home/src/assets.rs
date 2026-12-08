//! Task attachments and links (I1, I2): what a task's `attachments` and
//! `links` fields hold, and the checks on adding to them.
//!
//! A file is kept by the core beside the project's log, named by the hash
//! of its bytes (as doc images are), so the field records only that name,
//! and Markdown refers to it as `asset:<name>`. Everything here takes and
//! returns values; the method stores the bytes and writes the fields.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most bytes one file may have.
pub const FILE_BYTES: u64 = 25 * 1024 * 1024;
/// The most files one task holds.
pub const FILES_PER_TASK: usize = 100;
/// The most bytes of files one task holds.
pub const BYTES_PER_TASK: u64 = 256 * 1024 * 1024;
/// The most links one task holds.
pub const LINKS_PER_TASK: usize = 200;
/// The longest URL or title kept.
pub const MAX_URL: usize = 2048;
pub const MAX_TITLE: usize = 300;

/// A file on a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The hash of its bytes and an extension: what `asset:` refers to.
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// What the person called it (its file name, unless they gave one).
    #[serde(default)]
    pub title: String,
}

/// A link on a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    #[serde(default)]
    pub title: String,
}

/// What a file is, from its first bytes: a MIME type and an extension.
/// Anything not recognised is kept as plain bytes.
pub fn sniff(bytes: &[u8]) -> (&'static str, &'static str) {
    const KNOWN: &[(&[u8], &str, &str)] = &[
        (b"\x89PNG\r\n\x1a\n", "image/png", "png"),
        (b"\xff\xd8\xff", "image/jpeg", "jpg"),
        (b"GIF87a", "image/gif", "gif"),
        (b"GIF89a", "image/gif", "gif"),
        (b"%PDF-", "application/pdf", "pdf"),
    ];
    if let Some((_, mime, ext)) = KNOWN.iter().find(|(magic, ..)| bytes.starts_with(magic)) {
        return (mime, ext);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ("image/webp", "webp");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return ("video/mp4", "mp4");
    }
    if std::str::from_utf8(bytes).is_ok() {
        return ("text/plain", "txt");
    }
    ("application/octet-stream", "bin")
}

/// A field's list, read leniently: anything not a list of the shape is
/// empty.
pub fn read<T: for<'de> Deserialize<'de>>(field: Option<&Value>) -> Vec<T> {
    field
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// `list` with `file` added. The same bytes twice keep one (the title is
/// updated); past a cap, refused.
pub fn attach(list: &[Attachment], file: Attachment) -> Result<Vec<Attachment>, String> {
    if file.bytes == 0 || file.bytes > FILE_BYTES {
        return Err(format!("a file is 1 to {FILE_BYTES} bytes"));
    }
    let mut out = list.to_vec();
    if let Some(same) = out.iter_mut().find(|a| a.name == file.name) {
        same.title = file.title;
        return Ok(out);
    }
    if out.len() >= FILES_PER_TASK {
        return Err(format!("a task holds at most {FILES_PER_TASK} files"));
    }
    let held: u64 = out.iter().map(|a| a.bytes).sum();
    if held + file.bytes > BYTES_PER_TASK {
        return Err(format!(
            "a task holds at most {BYTES_PER_TASK} bytes of files"
        ));
    }
    out.push(file);
    Ok(out)
}

/// `list` without the file `name`, or an error when it has none.
pub fn detach(list: &[Attachment], name: &str) -> Result<Vec<Attachment>, String> {
    let name = name.strip_prefix("asset:").unwrap_or(name);
    if !list.iter().any(|a| a.name == name) {
        return Err(format!("the task has no file `{name}`"));
    }
    Ok(list.iter().filter(|a| a.name != name).cloned().collect())
}

/// Every `asset:<name>` a Markdown body refers to, in order, once each.
pub fn refs(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (i, _) in body.match_indices("asset:") {
        let name: String = body[i + "asset:".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
            .collect();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// A URL a link may hold: `http` or `https`, no spaces or control
/// characters, not too long.
pub fn check_url(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("a link is an http or https URL")?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("a link names a host".into());
    }
    if url.len() > MAX_URL || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "a link is at most {MAX_URL} characters, with no spaces"
        ));
    }
    Ok(())
}

/// `list` with `url` linked. The same URL twice keeps one; a title given
/// replaces the old one.
pub fn link(list: &[Link], url: &str, title: Option<&str>) -> Result<Vec<Link>, String> {
    check_url(url)?;
    let title: Option<String> = title.map(|t| t.trim().chars().take(MAX_TITLE).collect());
    let mut out = list.to_vec();
    if let Some(same) = out.iter_mut().find(|l| l.url == url) {
        if let Some(t) = title {
            same.title = t;
        }
        return Ok(out);
    }
    if out.len() >= LINKS_PER_TASK {
        return Err(format!("a task holds at most {LINKS_PER_TASK} links"));
    }
    out.push(Link {
        url: url.to_owned(),
        title: title.unwrap_or_default(),
    });
    Ok(out)
}

/// `list` without `url`, or an error when it has none.
pub fn unlink(list: &[Link], url: &str) -> Result<Vec<Link>, String> {
    if !list.iter().any(|l| l.url == url) {
        return Err(format!("the task has no link `{url}`"));
    }
    Ok(list.iter().filter(|l| l.url != url).cloned().collect())
}

#[cfg(test)]
mod tests;
