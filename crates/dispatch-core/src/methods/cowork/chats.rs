//! The person's past Claude Code chats on this machine, whichever app they
//! were in (`~/.claude/projects/<folder>/<id>.jsonl`): find one by what was
//! said in it, and read it. The app continues one with `claude --resume`.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::chat_text::{Said, cut, holds, said, snippet, words};

/// How long one search looks before it answers with what it has.
const BUDGET: Duration = Duration::from_secs(10);
const THREADS: usize = 4;
/// How much of each end of a transcript is read for its title and folder.
const END: u64 = 128 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchParams {
    /// Words one message must all hold. Left out: the latest chats.
    query: Option<String>,
    /// At most this many (default 20, at most 100).
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadParams {
    /// The chat's id, from `chat.search`.
    chat: String,
    /// The last this many messages (default 40, at most 400).
    limit: Option<usize>,
}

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
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ChatList {
    /// Newest first.
    pub chats: Vec<Chat>,
    /// Whether time ran out before every chat was looked through.
    pub partial: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ChatText {
    pub chat: Chat,
    /// Oldest first.
    pub messages: Vec<Said>,
}

fn projects() -> Result<PathBuf, RpcError> {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".claude/projects"))
        .ok_or_else(|| RpcError::internal("no HOME"))
}

fn updated(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

/// Every chat's transcript, newest first. Subagents' are in folders below
/// and are not chats.
fn transcripts(root: &Path) -> Vec<(PathBuf, i64)> {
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
fn chat(path: &Path, updated_at_ms: i64) -> Option<Chat> {
    let id = path.file_stem()?.to_str()?.to_owned();
    let lines = ends(path);
    // Only a line that names what is looked for is worth parsing.
    let last = |key: &str| {
        let named = format!("\"{key}\"");
        lines
            .iter()
            .rev()
            .filter(|l| l.contains(&named))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|l| {
                l[key]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(str::to_owned)
            })
    };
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
    })
}

/// What a line must hold to be worth parsing: the longest word that JSON
/// writes as it is. `None` when no word is.
fn sieve(words: &[String]) -> Option<regex::bytes::Regex> {
    let plain = words.iter().filter(|w| !w.contains(['"', '\\']));
    let longest = plain.max_by_key(|w| w.len())?;
    regex::bytes::RegexBuilder::new(&regex::escape(longest))
        .case_insensitive(true)
        .build()
        .ok()
}

/// Where `words` are all said in one message of the chat, if they are.
fn found(
    path: &Path,
    words: &[String],
    sieve: Option<&regex::bytes::Regex>,
    until: Instant,
    stop: &AtomicBool,
) -> Option<String> {
    let mut lines = BufReader::with_capacity(1 << 20, File::open(path).ok()?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        if Instant::now() > until {
            stop.store(true, Ordering::Relaxed);
            return None;
        }
        if sieve.is_some_and(|s| !s.is_match(&line)) {
            continue;
        }
        let Ok(e) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(s) = said(&e).filter(|s| holds(&s.text, words)) {
            return Some(snippet(&s.text, words, 90));
        }
    }
}

fn search_in(root: &Path, query: &str, limit: usize, budget: Duration) -> ChatList {
    let words = words(query);
    let sieve = sieve(&words);
    let all = transcripts(root);
    let until = Instant::now() + budget;
    let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    let hits: Mutex<Vec<(usize, Chat)>> = Mutex::default();
    let look = || {
        loop {
            // Files are taken newest first, so once enough are found the
            // rest are older and not wanted.
            let enough = hits.lock().is_ok_and(|h| h.len() >= limit);
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some((path, at)) = all.get(i).filter(|_| !enough) else {
                return;
            };
            if Instant::now() > until {
                stop.store(true, Ordering::Relaxed);
                return;
            }
            let Some(mut c) = chat(path, *at) else {
                continue;
            };
            if !words.is_empty() {
                c.snippet = found(path, &words, sieve.as_ref(), until, &stop);
                if c.snippet.is_none() && !holds(&c.title, &words) {
                    continue;
                }
            }
            if let Ok(mut h) = hits.lock() {
                h.push((i, c));
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..THREADS {
            s.spawn(look);
        }
    });
    let mut hits = hits.into_inner().unwrap_or_default();
    hits.sort_by_key(|(i, _)| *i);
    hits.truncate(limit);
    ChatList {
        chats: hits.into_iter().map(|(_, c)| c).collect(),
        partial: stop.into_inner(),
    }
}

fn read_in(root: &Path, id: &str, limit: usize) -> Result<ChatText, RpcError> {
    let missing = || RpcError::not_found(format!("no chat `{id}`"));
    // The id is matched against the files there are, never made a path.
    let (path, at) = transcripts(root)
        .into_iter()
        .find(|(p, _)| p.file_stem().is_some_and(|s| s == id))
        .ok_or_else(missing)?;
    let chat = chat(&path, at).ok_or_else(missing)?;
    let mut messages = std::collections::VecDeque::with_capacity(limit);
    let file = File::open(&path).map_err(|e| RpcError::internal(e.to_string()))?;
    for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
        if let Some(mut s) = serde_json::from_slice(&line).ok().as_ref().and_then(said) {
            s.text = cut(&s.text, 6000);
            if messages.len() == limit {
                messages.pop_front();
            }
            messages.push_back(s);
        }
    }
    Ok(ChatText {
        chat,
        messages: messages.into(),
    })
}

pub(super) fn register(table: &mut MethodTable) {
    table.add(
        method(
            "chat.search",
            "Find your past Claude Code chats on this machine by what was said in them, from \
             any app. With no query, the latest ones.",
            |ctx, p: SearchParams| {
                super::attended(ctx)?;
                let root = projects()?;
                let limit = p.limit.unwrap_or(20).clamp(1, 100);
                let query = p.query.unwrap_or_default();
                Ok(kernel::blocking(|| search_in(&root, &query, limit, BUDGET)))
            },
        )
        .positional(&["query"])
        .access(Access::Session),
    );
    table.add(
        method(
            "chat.read",
            "What was said in a past Claude Code chat: its last messages, without tool calls.",
            |ctx, p: ReadParams| {
                super::attended(ctx)?;
                let root = projects()?;
                let limit = p.limit.unwrap_or(40).clamp(1, 400);
                kernel::blocking(|| read_in(&root, &p.chat, limit))
            },
        )
        .positional(&["chat"])
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn write(root: &Path, name: &str, age_s: u64, lines: &[Value]) {
        let path = root.join("-Users-me-x").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(&path, text.join("\n")).unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(age_s);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn say(who: &str, text: &str) -> Value {
        json!({ "type": who, "cwd": "/Users/me/x", "message": { "content": [{ "type": "text", "text": text }] } })
    }

    #[test]
    fn chats_are_found_by_what_was_said_newest_first_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "old.jsonl",
            100,
            &[
                say("user", "Why does the login loop?"),
                say("assistant", "The cookie is dropped."),
            ],
        );
        write(
            root,
            "new.jsonl",
            1,
            &[
                say("user", "hello"),
                json!({ "type": "custom-title", "customTitle": "Login work" }),
                say("assistant", "Cookie fixed."),
            ],
        );
        write(root, "empty.jsonl", 0, &[json!({ "type": "mode" })]);
        let ids = |q: &str| -> Vec<String> {
            search_in(root, q, 10, BUDGET)
                .chats
                .into_iter()
                .map(|c| c.id)
                .collect()
        };
        assert_eq!(ids(""), ["new", "old"]);
        assert_eq!(ids("COOKIE"), ["new", "old"]);
        assert_eq!(ids("cookie dropped"), ["old"]);
        assert_eq!(ids("login work"), ["new"], "a title counts");
        assert_eq!(ids("nowhere"), [""; 0]);

        let old = &search_in(root, "dropped", 1, BUDGET).chats[0];
        assert_eq!(old.title, "Why does the login loop?");
        assert_eq!(old.folder.as_deref(), Some("/Users/me/x"));
        assert_eq!(old.snippet.as_deref(), Some("The cookie is dropped."));

        let read = read_in(root, "old", 1).unwrap();
        assert_eq!(read.messages.len(), 1);
        assert_eq!(read.messages[0].text, "The cookie is dropped.");
        for bad in ["../old", "nope", ""] {
            assert!(read_in(root, bad, 1).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_word_json_writes_differently_is_still_found() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.jsonl",
            0,
            &[say("user", r#"the "odd\path" thing"#)],
        );
        for q in [r#""odd\path""#, r#"THING "odd\path""#, "Thing"] {
            assert_eq!(search_in(dir.path(), q, 9, BUDGET).chats.len(), 1, "{q}");
        }
    }

    #[test]
    fn a_search_out_of_time_says_so() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.jsonl", 0, &[say("user", "hi")]);
        assert!(search_in(dir.path(), "hi", 10, Duration::ZERO).partial);
    }
}
