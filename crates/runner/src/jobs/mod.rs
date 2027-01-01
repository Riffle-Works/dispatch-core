//! The jobs a run's agent leaves behind when its turn ends: a `slot run`
//! still queued or running, and a command its shell left in the background.
//!
//! `slot run` writes what becomes of it to a record under the check slots'
//! folder (`jobs/<run>/<id>.jsonl`, a line per change) and holds a lock
//! beside it for as long as it lives. The lock goes with the process, so a
//! job that was killed, or a machine that restarted, never reads as alive,
//! and a core that starts again finds the same jobs. A background command
//! is found by its process group: each of Claude Code's shells leads its
//! own and notes its pid ([`note_shell`]).

mod record;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use terminals::platform;

use record::{Record, read};

pub use record::Ticket;

use crate::slots::Slots;
use crate::text::inline;

/// How long a job may wait for its slot, run, or stay in the background
/// before its agent is told it is still at it.
const QUEUED: Duration = Duration::from_hours(12);
const RUNNING: Duration = Duration::from_hours(2);
const BACKGROUND: Duration = Duration::from_hours(1);
/// How much of a command a person is shown.
const COMMAND_CHARS: usize = 80;

/// What kind of job it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    /// A `slot run`.
    Slot,
    /// A command the agent's shell left running.
    Background,
}

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    /// It waits for a check slot.
    Queued,
    Running,
}

/// A job a run waits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: JobKind,
    /// What it runs; empty for a background command.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    pub state: JobState,
    /// Since when it is in that state.
    pub since_ms: i64,
}

/// How a job a run waited on came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// It exited with this code.
    Exited(i32),
    /// Its process is gone and nothing says how it went.
    Lost,
    /// It is still at it after as long as a run waits.
    Overdue,
}

impl Job {
    /// The job in a few words, for a person.
    pub fn words(&self) -> String {
        let state = match self.state {
            JobState::Queued => "queued",
            JobState::Running => "running",
        };
        format!("{} ({state})", self.name())
    }

    fn name(&self) -> String {
        if self.command.is_empty() {
            return "a background command".into();
        }
        let whole = inline(&self.command);
        let mut short: String = whole.chars().take(COMMAND_CHARS).collect();
        if short.len() < whole.len() {
            short.push('…');
        }
        format!("its job `{short}`")
    }

    /// How it came out, for its agent.
    pub fn ended(&self, end: &End) -> String {
        let name = self.name();
        match end {
            End::Exited(75) => format!(
                "{name} ended with exit code 75: if that is from `--wait`, no slot was free and it never ran"
            ),
            End::Exited(code) => format!("{name} ended with exit code {code}"),
            End::Lost if self.kind == JobKind::Background => {
                format!("{name} ended; what it printed says how it went")
            }
            End::Lost => {
                format!("{name} ended without saying how it went: it was stopped or killed")
            }
            End::Overdue => {
                let state = match self.state {
                    JobState::Queued => "queued",
                    JobState::Running => "running",
                };
                format!(
                    "{name} is still {state} after as long as Dispatch waits: look at it, and \
                     stop it if it hangs"
                )
            }
        }
    }

    /// Whether it has been where it is for longer than a run waits;
    /// `limit` stands in for every limit (tests).
    pub fn overdue(&self, now_ms: i64, limit: Option<Duration>) -> bool {
        let limit = limit.unwrap_or(match (self.kind, self.state) {
            (JobKind::Background, _) => BACKGROUND,
            (JobKind::Slot, JobState::Queued) => QUEUED,
            (JobKind::Slot, JobState::Running) => RUNNING,
        });
        u128::try_from(now_ms.saturating_sub(self.since_ms)).unwrap_or(0) >= limit.as_millis()
    }
}

/// `DISPATCH_JOB_WAIT_MS` when set (tests): every limit at once.
pub fn limit_from_env() -> Option<Duration> {
    let set = std::env::var("DISPATCH_JOB_WAIT_MS").ok()?;
    set.parse().ok().map(Duration::from_millis)
}

/// A run's or session's id, when it is safe as a file's name.
fn plain(id: &str) -> Option<&str> {
    let ok = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then_some(id)
}

/// Where run `run`'s jobs are recorded.
pub fn folder(slots: &Slots, run: &str) -> Option<PathBuf> {
    Some(slots.dir.join("jobs").join(plain(run)?))
}

/// Where session `session` of run `run` notes its shells.
pub fn shells(slots: &Slots, run: &str, session: &str) -> Option<PathBuf> {
    Some(folder(slots, run)?.join(format!("{}.shells", plain(session)?)))
}

/// What each of the agent's shells runs first, so what it leaves in the
/// background can be found by its process group.
pub fn note_shell(file: &Path) -> String {
    let file = crate::prompt::shell_word(&file.to_string_lossy());
    format!("{{ echo $$ >> {file}; }} 2>/dev/null\n")
}

/// Whether the process that holds job `id`'s lock is alive.
fn alive(dir: &Path, id: &str) -> bool {
    File::open(dir.join(format!("{id}.lock"))).is_ok_and(|f| f.try_lock().is_err())
}

/// Job `id`'s record, and whether its process is alive.
fn look(dir: &Path, id: &str) -> Option<(Record, bool)> {
    // The lock first: one that is free by now has written all it will.
    let alive = alive(dir, id);
    let text = std::fs::read_to_string(dir.join(format!("{id}.jsonl"))).ok()?;
    Some((read(id, &text)?, alive))
}

/// The names in `dir` that end in `.<extension>`, without it, sorted.
fn names(dir: &Path, extension: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_suffix(extension)?
                .strip_suffix('.')
                .map(str::to_owned)
        })
        .collect();
    out.sort();
    out
}

/// The jobs in `dir` still queued or running that a session `mine` says is
/// the run's agent's started.
pub fn live(dir: &Path, mine: impl Fn(&str) -> bool, now_ms: i64) -> Vec<Job> {
    let slots: Vec<Record> = names(dir, "jsonl")
        .iter()
        .filter_map(|id| look(dir, id))
        .filter(|(r, alive)| *alive && r.code.is_none() && mine(&r.session))
        .map(|(r, _)| r)
        .collect();
    let mut groups: Vec<u32> = names(dir, "shells")
        .iter()
        .filter(|session| mine(session))
        .filter_map(|s| std::fs::read_to_string(dir.join(format!("{s}.shells"))).ok())
        .flat_map(|t| {
            t.lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect();
    groups.sort_unstable();
    groups.dedup();
    let background = groups
        .into_iter()
        .filter(|g| platform::left_behind(*g))
        // A `slot run` left in the background is its own job already.
        .filter(|g| !slots.iter().any(|r| platform::in_group(r.pid, *g)))
        .map(|g| Job {
            id: format!("group-{g}"),
            kind: JobKind::Background,
            command: String::new(),
            state: JobState::Running,
            since_ms: now_ms,
        })
        .collect::<Vec<_>>();
    slots.into_iter().map(|r| r.job).chain(background).collect()
}

/// Where `job` is now, or how it came out.
pub fn now(dir: &Path, job: &Job, now_ms: i64, limit: Option<Duration>) -> Result<Job, End> {
    let seen = match job.kind {
        JobKind::Background => {
            let group = job.id.strip_prefix("group-").and_then(|g| g.parse().ok());
            if !group.is_some_and(platform::left_behind) {
                return Err(End::Lost);
            }
            job.clone()
        }
        JobKind::Slot => match look(dir, &job.id) {
            Some((Record { code: Some(c), .. }, _)) => return Err(End::Exited(c)),
            Some((r, true)) => r.job,
            _ => return Err(End::Lost),
        },
    };
    if seen.overdue(now_ms, limit) {
        Err(End::Overdue)
    } else {
        Ok(seen)
    }
}

/// The runs whose jobs are recorded.
pub fn recorded(slots: &Slots) -> Vec<String> {
    std::fs::read_dir(slots.dir.join("jobs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(dir: &Path) -> Slots {
        Slots {
            dir: dir.to_path_buf(),
            count: 1,
        }
    }

    fn words(command: &str) -> Vec<String> {
        command.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_job_is_live_until_it_ends_and_its_code_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = slots(tmp.path());
        let dir = folder(&slots, "r-1").unwrap();
        let mut ticket = Ticket::open(&slots, "r-1", "t1", &words("just check")).unwrap();
        let found = live(&dir, |s| s == "t1", 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].words(), "its job `just check` (queued)");
        assert!(live(&dir, |s| s == "t2", 0).is_empty(), "another session's");
        ticket.running();
        let at = kernel::now_ms();
        let seen = now(&dir, &found[0], at, None).unwrap();
        assert_eq!(seen.state, JobState::Running);
        ticket.ended(3);
        assert_eq!(live(&dir, |_| true, 0), Vec::new());
        assert_eq!(now(&dir, &seen, at, None), Err(End::Exited(3)));
    }

    #[test]
    fn a_job_whose_process_is_gone_is_lost_never_alive() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = slots(tmp.path());
        let dir = folder(&slots, "r-1").unwrap();
        let ticket = Ticket::open(&slots, "r-1", "t1", &words("just check")).unwrap();
        let job = live(&dir, |_| true, 0).remove(0);
        drop(ticket);
        // A child another test forks right now keeps the lock until it execs.
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while alive(&dir, &job.id) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(live(&dir, |_| true, 0), Vec::new());
        assert_eq!(now(&dir, &job, 0, None), Err(End::Lost));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            now(&dir, &job, 0, None),
            Err(End::Lost),
            "nor is one with no record"
        );
    }

    #[test]
    fn a_job_is_overdue_by_where_it_has_been_since() {
        let mut job = Job {
            id: "1-a".into(),
            kind: JobKind::Slot,
            command: "just check".into(),
            state: JobState::Queued,
            since_ms: 0,
        };
        let hours = |h: i64| h * 3_600_000;
        assert!(!job.overdue(hours(11), None));
        assert!(job.overdue(hours(12), None));
        job.state = JobState::Running;
        assert!(!job.overdue(hours(1), None));
        assert!(job.overdue(hours(2), None));
        assert!(job.overdue(5, Some(Duration::from_millis(5))));
    }

    #[test]
    fn only_a_plain_id_names_a_folder() {
        let slots = slots(Path::new("/s"));
        assert!(folder(&slots, "r-1f").is_some());
        for bad in ["", "..", "a/b", "r 1"] {
            assert!(folder(&slots, bad).is_none(), "{bad}");
        }
        assert!(shells(&slots, "r-1", "../t").is_none());
    }
}
