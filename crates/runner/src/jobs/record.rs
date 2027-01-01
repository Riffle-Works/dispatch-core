//! The record a `slot run` keeps of itself: written by its own process,
//! read by the core.

use std::fs::{File, OpenOptions};
use std::io::Write;

use serde::{Deserialize, Serialize};

use super::{Job, JobKind, JobState, folder};
use crate::slots::Slots;

/// One line of a job's record.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is")]
enum Line {
    #[serde(rename_all = "camelCase")]
    Queued {
        /// The session (terminal) that started it.
        session: String,
        pid: u32,
        command: String,
        at_ms: i64,
    },
    #[serde(rename_all = "camelCase")]
    Running { at_ms: i64 },
    #[serde(rename_all = "camelCase")]
    Ended { code: i32, at_ms: i64 },
}

/// What a job's record says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Record {
    pub job: Job,
    pub session: String,
    pub pid: u32,
    pub code: Option<i32>,
}

/// Read a record. A last line cut short (its writer died) is left out.
pub(super) fn read(id: &str, text: &str) -> Option<Record> {
    let mut lines = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok());
    let Some(Line::Queued {
        session,
        pid,
        command,
        at_ms,
    }) = lines.next()
    else {
        return None;
    };
    let mut out = Record {
        job: Job {
            id: id.to_owned(),
            kind: JobKind::Slot,
            command,
            state: JobState::Queued,
            since_ms: at_ms,
        },
        session,
        pid,
        code: None,
    };
    for line in lines {
        match line {
            Line::Running { at_ms } => {
                out.job.state = JobState::Running;
                out.job.since_ms = at_ms;
            }
            Line::Ended { code, .. } => out.code = Some(code),
            Line::Queued { .. } => {}
        }
    }
    Some(out)
}

/// The record a `slot run` keeps of itself.
#[derive(Debug)]
pub struct Ticket {
    log: File,
    /// Locked until this process is gone.
    _lock: File,
}

impl Ticket {
    /// Record that `command` waits for a slot, for `session` of run `run`.
    /// `None` when it cannot be recorded: the command matters more.
    pub fn open(slots: &Slots, run: &str, session: &str, command: &[String]) -> Option<Ticket> {
        let dir = folder(slots, run)?;
        std::fs::create_dir_all(&dir).ok()?;
        let pid = std::process::id();
        let id = format!("{pid}-{}", kernel::random_hex(4));
        // Locked before the record exists: whoever finds the record finds
        // its job alive.
        let lock = File::create(dir.join(format!("{id}.lock"))).ok()?;
        lock.try_lock().ok()?;
        let log = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(dir.join(format!("{id}.jsonl")))
            .ok()?;
        let mut ticket = Ticket { log, _lock: lock };
        ticket.say(&Line::Queued {
            session: session.to_owned(),
            pid,
            command: command.join(" "),
            at_ms: kernel::now_ms(),
        });
        Some(ticket)
    }

    fn say(&mut self, line: &Line) {
        if let Ok(text) = serde_json::to_string(line) {
            let _ = self.log.write_all(format!("{text}\n").as_bytes());
        }
    }

    /// It has its slot and starts.
    pub fn running(&mut self) {
        self.say(&Line::Running {
            at_ms: kernel::now_ms(),
        });
    }

    /// It ended with `code`.
    pub fn ended(mut self, code: i32) {
        self.say(&Line::Ended {
            code,
            at_ms: kernel::now_ms(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_cut_short_reads_up_to_there() {
        let first = r#"{"is":"queued","session":"t1","pid":7,"command":"c","atMs":1}"#;
        let r = read("7-a", &format!("{first}\n{{\"is\":\"runn")).unwrap();
        assert_eq!(r.job.state, JobState::Queued);
        assert!(read("7-a", "{\"is\":\"que").is_none());
    }
}
