//! Claude Code's transcripts on this machine, as files: where they are,
//! which one is a chat's, and what each is called.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::chat_text::{cut, said};

/// How much of each end of a transcript is read for its title and folder.
const END: u64 = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    /// Claude Code's session id: `claude --resume <id>` continues it.
    pub id: String,
    pub title: String,
    /// The folder it worked in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub updated_at_ms: i64,
    /// Where the words were found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Whether it is imported (`chat.import`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
    /// Whether a program had it, not a person: a script, or a Dispatch run.
    #[serde(skip)]
    pub scripted: bool,
}

/// Where Claude Code keeps its transcripts: `~/.claude/projects`, or under
/// `CLAUDE_CONFIG_DIR` where that is set.
pub fn projects() -> Result<PathBuf, RpcError> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))
        .map(|d| d.join("projects"))
        .ok_or_else(|| RpcError::internal("no HOME"))
}

pub fn updated(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

/// Every chat's transcript, newest first. Subagents' are in folders below
/// and are not chats.
pub fn transcripts(root: &Path) -> Vec<(PathBuf, i64)> {
    let folders = std::fs::read_dir(root).into_iter().flatten().flatten();
    let mut all: Vec<(PathBuf, i64)> = folders
        .filter_map(|d| std::fs::read_dir(d.path()).ok())
        .flat_map(|files| files.flatten().map(|f| f.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .map(|p| {
            let at = updated(&p);
            (p, at)
        })
        .collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all
}

/// The whole lines in the first and last `END` bytes.
fn ends(path: &Path) -> Vec<String> {
    let read = || -> std::io::Result<String> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let mut bytes = Vec::new();
        (&mut f).take(END).read_to_end(&mut bytes)?;
        if len > END {
            bytes.push(b'\n');
            f.seek(SeekFrom::Start(len.saturating_sub(END).max(END)))?;
            f.read_to_end(&mut bytes)?;
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    read()
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A chat's row: its title is the one given it, else the one Claude Code
/// made, else its first prompt. `None` for a file nobody said anything in.
pub fn chat(path: &Path, updated_at_ms: i64) -> Option<Chat> {
    let id = path.file_stem()?.to_str()?.to_owned();
    let lines = ends(path);
    // Only a line that names what is looked for is worth parsing.
    let named = |key: &str, l: &String| -> Option<String> {
        let line: Value = l
            .contains(&format!("\"{key}\""))
            .then(|| serde_json::from_str(l).ok())??;
        let text = line[key].as_str().filter(|t| !t.trim().is_empty())?;
        Some(text.to_owned())
    };
    let last = |key: &str| lines.iter().rev().find_map(|l| named(key, l));
    // A person's chat stays theirs when a script adds to it, and a script's
    // becomes theirs once they carry it on.
    let program = |app: Option<String>| app.is_some_and(|a| a.starts_with("sdk"));
    let opened = lines.iter().find_map(|l| named("entrypoint", l));
    let first = || {
        lines
            .iter()
            .filter_map(|l| said(&serde_json::from_str(l).ok()?))
            .find(|s| s.who == "person")
            .map(|s| s.text)
    };
    let title = last("customTitle")
        .or_else(|| last("aiTitle"))
        .or_else(first)?;
    Some(Chat {
        id,
        title: cut(title.lines().next().unwrap_or_default().trim(), 120),
        folder: last("cwd"),
        updated_at_ms,
        snippet: None,
        imported: false,
        scripted: program(opened) && program(last("entrypoint")),
    })
}

/// A chat's transcript by its id. The id is matched against the files there
/// are, never made a path.
pub fn find(root: &Path, id: &str) -> Option<(PathBuf, i64)> {
    transcripts(root)
        .into_iter()
        .find(|(p, _)| p.file_stem().is_some_and(|s| s == id))
}
