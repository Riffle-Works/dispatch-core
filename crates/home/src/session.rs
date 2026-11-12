//! Teammates' sessions, on the line.
//!
//! A core publishes a small record of each of its own sessions working on a
//! shared project: what it is, where it is and what it holds. Every core
//! applies them, so each sees the others' sessions. A device publishes only
//! for its own machine: the first record a device sends binds its machine
//! to it, and a later record naming a machine bound to another device (or a
//! second machine for the same device) is refused and changes nothing.
//! Ended records are forgotten a day after they ended, by the line's clock.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};

use crate::rules::{Ack, Board, HomeEvent, Refusal};

/// How long an ended session stays on the board.
pub const KEEP_ENDED_MS: i64 = 86_400_000;

/// One session, as its core publishes it. No folder, no token, no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    /// The publishing core's machine id.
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
}

impl SessionRecord {
    /// Where the board keeps it: `machine/session`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.machine, self.session)
    }
}

/// A record as the board holds it, with when the line last carried it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub record: SessionRecord,
    pub seq: u64,
    pub at_ms: i64,
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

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
    if record
        .label
        .as_ref()
        .is_some_and(|l| l.chars().count() > 200)
    {
        return Some("a session's label is at most 200 characters");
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
    if let Some(device) = device {
        let held = board.machines.get(&record.machine);
        let elsewhere = board
            .machines
            .iter()
            .any(|(machine, d)| d == device && *machine != record.machine);
        if held.is_some_and(|d| d != device) || elsewhere {
            return Ack::Refused(Refusal::NotYourMachine {
                machine: record.machine.clone(),
            });
        }
        board
            .machines
            .entry(record.machine.clone())
            .or_insert_with(|| device.to_owned());
    }
    let key = record.key();
    if board
        .sessions
        .get(&key)
        .is_some_and(|s| s.record == *record)
    {
        return applied(stamp.seq - 1);
    }
    board.sessions.insert(
        key.clone(),
        Seen {
            record: record.clone(),
            seq: stamp.seq,
            at_ms: stamp.at_ms,
        },
    );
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
        .filter(|(_, s)| s.record.ended_ms.is_some() && stamp.at_ms - s.at_ms >= KEEP_ENDED_MS)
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
