//! The person's past Claude Code chats on this machine, whichever app they
//! were in (`~/.claude/projects/<folder>/<id>.jsonl`): find one by what was
//! said in it, and read it.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::chat_text::{Said, cut, holds, said, snippet, words};
use super::imports::Imports;
use super::transcript::{Chat, chat, projects, transcripts};

/// How long one search looks before it answers with what it has.
const BUDGET: Duration = Duration::from_secs(10);
const THREADS: usize = 4;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchParams {
    /// Words one message must all hold. Left out: the latest chats.
    query: Option<String>,
    /// At most this many (default 20, at most 500).
    limit: Option<usize>,
    /// Only chats that worked in this folder or one inside it.
    folder: Option<String>,
    /// Only chats a person had: none a script or a Dispatch run did.
    #[serde(default)]
    mine: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadParams {
    /// The chat's id, from `chat.search`.
    chat: String,
    /// The last this many messages (default 40, at most 400).
    limit: Option<usize>,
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

/// Which chats a search wants.
#[derive(Debug, Default)]
struct Want<'a> {
    query: &'a str,
    folder: Option<&'a Path>,
    mine: bool,
}

impl Want<'_> {
    /// Whether a chat is one of them, going by all but what was said.
    fn takes(&self, c: &Chat) -> bool {
        let inside = |f: &Path| {
            c.folder
                .as_deref()
                .is_some_and(|c| Path::new(c).starts_with(f))
        };
        !(self.mine && c.scripted) && self.folder.is_none_or(inside)
    }
}

fn search_in(root: &Path, want: &Want<'_>, limit: usize, budget: Duration) -> ChatList {
    let words = words(want.query);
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
            let Some(mut c) = chat(path, *at).filter(|c| want.takes(c)) else {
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

/// The last `limit` things said in the transcript at `path`.
fn read(path: &Path, at: i64, limit: usize) -> Result<ChatText, RpcError> {
    let chat = chat(path, at).ok_or_else(|| RpcError::not_found("nobody said anything in it"))?;
    let mut messages = std::collections::VecDeque::with_capacity(limit);
    let file = File::open(path).map_err(|e| RpcError::internal(e.to_string()))?;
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

pub(super) fn register(table: &mut MethodTable, imports: &Arc<Imports>) {
    table.add(
        method(
            "chat.search",
            "Find your past Claude Code chats on this machine by what was said in them, from \
             any app. With no query, the latest ones.",
            |ctx, p: SearchParams| {
                super::attended(ctx)?;
                let root = projects()?;
                let limit = p.limit.unwrap_or(20).clamp(1, 500);
                let want = Want {
                    query: p.query.as_deref().unwrap_or_default(),
                    folder: p.folder.as_deref().map(Path::new),
                    mine: p.mine,
                };
                let mut found = kernel::blocking(|| search_in(&root, &want, limit, BUDGET));
                let ids = ctx.kernel.read(Imports::ids)?;
                for c in &mut found.chats {
                    c.imported = ids.contains(&c.id);
                }
                Ok(found)
            },
        )
        .reads()
        .positional(&["query"])
        .paths(&["folder"])
        .access(Access::Session),
    );
    let kept = imports.clone();
    table.add(
        method(
            "chat.read",
            "What was said in a past Claude Code chat: its last messages, without tool calls.",
            move |ctx, p: ReadParams| {
                super::attended(ctx)?;
                let limit = p.limit.unwrap_or(40).clamp(1, 400);
                let imported = ctx.kernel.read(Imports::ids)?.contains(&p.chat);
                kernel::blocking(|| {
                    let (path, at) = kept
                        .locate(&projects()?, &p.chat, imported)
                        .ok_or_else(|| RpcError::not_found(format!("no chat `{}`", p.chat)))?;
                    let mut text = read(&path, at, limit)?;
                    text.chat.imported = imported;
                    Ok(text)
                })
            },
        )
        .reads()
        .positional(&["chat"])
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::transcript::find;
    use super::*;

    fn said(query: &str) -> Want<'_> {
        Want {
            query,
            ..Want::default()
        }
    }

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
            search_in(root, &said(q), 10, BUDGET)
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

        let old = &search_in(root, &said("dropped"), 1, BUDGET).chats[0];
        assert_eq!(old.title, "Why does the login loop?");
        assert_eq!(old.folder.as_deref(), Some("/Users/me/x"));
        assert_eq!(old.snippet.as_deref(), Some("The cookie is dropped."));

        let (path, at) = find(root, "old").unwrap();
        let read = read(&path, at, 1).unwrap();
        assert_eq!(read.messages.len(), 1);
        assert_eq!(read.messages[0].text, "The cookie is dropped.");
        for bad in ["../old", "nope", ""] {
            assert_eq!(find(root, bad), None, "{bad}");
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
            assert_eq!(
                search_in(dir.path(), &said(q), 9, BUDGET).chats.len(),
                1,
                "{q}"
            );
        }
    }

    #[test]
    fn a_search_out_of_time_says_so() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.jsonl", 0, &[say("user", "hi")]);
        assert!(search_in(dir.path(), &said("hi"), 10, Duration::ZERO).partial);
    }

    #[test]
    fn a_search_can_keep_to_a_folder_and_to_chats_a_person_had() {
        let dir = tempfile::tempdir().unwrap();
        let from = |app: &str, folder: &str| {
            let mut line = say("user", "hi");
            line["entrypoint"] = json!(app);
            line["cwd"] = json!(folder);
            [line]
        };
        write(dir.path(), "a.jsonl", 4, &from("cli", "/w/shop"));
        write(
            dir.path(),
            "b.jsonl",
            3,
            &from("claude-desktop", "/w/shop/.claude/worktrees/x"),
        );
        write(dir.path(), "c.jsonl", 2, &from("sdk-cli", "/w/shop"));
        let [by_hand] = from("cli", "/w/shop-two");
        let [by_script] = from("sdk-cli", "/w/shop-two");
        write(dir.path(), "d.jsonl", 1, &[by_hand, by_script]);
        let ids = |folder: Option<&str>, mine| -> Vec<String> {
            let want = Want {
                query: "",
                folder: folder.map(Path::new),
                mine,
            };
            let found = search_in(dir.path(), &want, 9, BUDGET);
            found.chats.into_iter().map(|c| c.id).collect()
        };
        assert_eq!(ids(None, false), ["d", "c", "b", "a"]);
        assert_eq!(ids(None, true), ["d", "b", "a"]);
        assert_eq!(ids(Some("/w/shop"), true), ["b", "a"]);
    }
}
