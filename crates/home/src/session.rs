//! Teammates' sessions, on the line.
//!
//! A core publishes a small record of each of its own sessions working on a
//! shared project: what it is, where it is and what it holds. Every core
//! applies them, so each sees the others' sessions. On a sealed line a
//! record is kept under the device it was opened from (the core that opens
//! it stamps the verified sender; the sender cannot), so a device only ever
//! replaces or ends its own records. The machine a record names is shown
//! beside it and never decides whose it is. Ended records are forgotten a
//! day after they ended, by the line's clock.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};

use crate::rules::{Ack, Board, HomeEvent, Refusal};

/// How long an ended session stays on the board.
pub const KEEP_ENDED_MS: i64 = 86_400_000;

/// The most live records one publisher keeps on a board.
pub const MAX_LIVE: usize = 200;

/// The most a record's purpose and tags may be on the line. Twice what a
/// core lets its own sessions set, so a reader's cap is what shows.
pub const MAX_PURPOSE_CHARS: usize = 400;
pub const MAX_TAGS: usize = 16;
pub const MAX_TAG_CHARS: usize = 64;

/// The kinds a session may be.
pub const KINDS: &[&str] = &["terminal", "agent"];

/// The reserved kind (and session id) of a core's announcement of its rules
/// version on a shared line: a record, so cores on rules 2 read it without
/// stopping (they refuse it as malformed and change nothing), never a
/// session to show. Published ended, kept for good, one per device.
pub const CORE: &str = "core";

impl SessionRecord {
    /// Whether this is a core's announcement rather than a session.
    pub fn is_core(&self) -> bool {
        self.kind == CORE
    }
}

/// One session, as its core publishes it. No folder, no token, no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    /// The publishing core's machine id, for display only.
    pub machine: String,
    /// The session's id on that machine.
    pub session: String,
    /// `terminal` or `agent`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The session's state in one word (`working`, `blocked`, `ended`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The task it works on, when it holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The run it works for, when it is a run's session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub started_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    /// The publishing core's rules version, so teammates can tell what its
    /// core reads (team mail needs `mail::MAIL_RULES`); absent from cores
    /// older than that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<u32>,
    /// What the session is for, in one line, when it or its person said.
    /// Its core's own words: a reader cleans and caps them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// A few words to find it by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// A record as the board holds it: who published it (the verified device;
/// `None` on a line no device signs) and when the line last carried it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub record: SessionRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub seq: u64,
    pub at_ms: i64,
}

impl Seen {
    /// Whose record it is: the device, or on an unsigned line the machine.
    pub fn owner(&self) -> &str {
        self.device.as_deref().unwrap_or(&self.record.machine)
    }
}

/// Where the board keeps a record: `owner/session`. Device ids are URL-safe
/// base64 and machine ids plain words, so neither holds a `/`.
pub fn key(owner: &str, session: &str) -> String {
    format!("{owner}/{session}")
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

/// A plain word of 1 to 64 letters, digits, `-`, `_` or `.`.
fn word_ok(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 64
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Why a record is malformed, if it is.
fn malformed(record: &SessionRecord) -> Option<&'static str> {
    if !word_ok(&record.machine) || !word_ok(&record.session) {
        return Some("a session record names its machine and session in plain words");
    }
    if record.is_core() {
        if record.session != CORE || record.rules.is_none() || record.ended_ms.is_none() {
            return Some("a core's announcement is the ended record `core` with its rules");
        }
    } else if !KINDS.contains(&record.kind.as_str()) {
        return Some("a session is a `terminal` or an `agent`");
    }
    let words = [&record.client, &record.state, &record.task, &record.run];
    if words
        .iter()
        .any(|w| w.as_deref().is_some_and(|w| !word_ok(w)))
    {
        return Some(
            "a session's client, state, task and run are plain words of 1 to 64 characters",
        );
    }
    if record
        .label
        .as_ref()
        .is_some_and(|l| l.chars().count() > 200 || l.contains('\n'))
    {
        return Some("a session's label is one line of at most 200 characters");
    }
    if record
        .purpose
        .as_ref()
        .is_some_and(|p| p.chars().count() > MAX_PURPOSE_CHARS)
        || record.tags.len() > MAX_TAGS
        || record
            .tags
            .iter()
            .any(|t| t.chars().count() > MAX_TAG_CHARS)
    {
        return Some("a session's purpose is at most 400 characters, with at most 16 tags of 64");
    }
    None
}

/// Record a session, as published by `device` (`None` on a line no device
/// signs: one person's own machines).
pub(crate) fn record(
    board: &mut Board,
    stamp: &Stamp,
    device: Option<&str>,
    record: &SessionRecord,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    if let Some(why) = malformed(record) {
        return Ack::Refused(Refusal::BadSession { reason: why.into() });
    }
    let seen = Seen {
        record: record.clone(),
        device: device.map(str::to_owned),
        seq: stamp.seq,
        at_ms: stamp.at_ms,
    };
    let owner = seen.owner().to_owned();
    let key = key(&owner, &record.session);
    let held = board.sessions.get(&key);
    if held.is_some_and(|s| s.record == *record) {
        return applied(stamp.seq - 1);
    }
    let live = board
        .sessions
        .values()
        .filter(|s| s.owner() == owner && s.record.ended_ms.is_none())
        .count();
    if held.is_none() && record.ended_ms.is_none() && live >= MAX_LIVE {
        return Ack::Refused(Refusal::BadSession {
            reason: format!("one device keeps at most {MAX_LIVE} live sessions on a board"),
        });
    }
    board.sessions.insert(key.clone(), seen);
    events.push(HomeEvent::Session {
        key,
        record: Some(record.clone()),
        rev: stamp.seq,
    });
    forget_ended(board, stamp, events);
    applied(stamp.seq)
}

/// Drop records that ended more than a day before this command.
fn forget_ended(board: &mut Board, stamp: &Stamp, events: &mut Vec<HomeEvent>) {
    let old: Vec<String> = board
        .sessions
        .iter()
        .filter(|(_, s)| {
            !s.record.is_core()
                && s.record.ended_ms.is_some()
                && stamp.at_ms - s.at_ms >= KEEP_ENDED_MS
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in old {
        board.sessions.remove(&key);
        events.push(HomeEvent::Session {
            key,
            record: None,
            rev: stamp.seq,
        });
    }
}
