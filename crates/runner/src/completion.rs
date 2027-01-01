//! Whether a run's agent is done, by its own explicit word
//! (`record_done`), never by guessing from its summary. Decides, from
//! values, what the end of a turn means: go on to the checks, wait for a
//! job the agent left, resume it, or stop for a decision. Nothing opens or
//! merges until the agent says it is done ([`blocks`]).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::jobs::{End, Job, JobKind};
use crate::model::{Phase, Run, RunState};

/// How often an agent that says it is not done is resumed to finish.
pub const MAX_RESUMES: u32 = 3;
/// How often one run waits on jobs, so an agent that only ever starts
/// another job does not go on for good.
pub const MAX_WAITS: u32 = 20;
/// The longest `left`.
const LEFT_CHARS: usize = 2000;

/// What the agent says of its work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Stated {
    pub done: bool,
    /// What is left, when it is not done: its own words, data, not
    /// instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    /// The commit it said so on.
    pub head: String,
    /// The session it said so in.
    pub session: String,
    pub at_ms: i64,
}

/// Why a run stopped short of its checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HoldKind {
    /// Its agent says it is not done, and did not finish when resumed.
    Unfinished,
    /// Its agent does not say whether it is done, though asked.
    Unconfirmed,
}

/// A run stopped for a decision: `run.sendBack` or a message resumes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hold {
    pub kind: HoldKind,
    pub why: String,
}

/// Whether a run's agent is done. Until `stated.done`, with nothing in
/// `waiting`, the run is not ready and nothing opens or merges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Completion {
    /// What its agent last said (`record_done`); cleared when the run is
    /// sent back or its agent commits more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stated: Option<Stated>,
    /// The jobs its agent left that the run waits on, between turns.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Job>,
    /// Set while it waits for a decision instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// How often it was resumed to finish since it was last sent back or
    /// spoken to.
    pub resumed: u32,
    /// Whether it was asked if it is done, and has not said since.
    pub asked: bool,
    /// How often it waited on jobs, likewise.
    pub waits: u32,
    /// Jobs its agent was told run on, not waited on again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub told: Vec<String>,
}

/// What the end of a turn means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The agent is done: on to the checks.
    Check,
    /// Wait for [`Completion::waiting`].
    Wait,
    /// Resume the agent to finish what is left.
    Finish,
    /// Ask the agent whether it is done.
    Ask,
    /// Stop for a decision.
    Hold(Hold),
}

/// What a turn that ended left behind.
#[derive(Debug, Clone, Default)]
pub struct Left {
    /// The session that ended.
    pub session: String,
    /// Its worktree's commit, and whether nothing is uncommitted.
    pub head: String,
    pub clean: bool,
    /// The jobs still queued or running.
    pub jobs: Vec<Job>,
}

/// Read what `run.record` was given as a statement.
pub fn read(
    entry: &Value,
    phase: Phase,
    head: String,
    session: String,
    at_ms: i64,
) -> Result<Stated, String> {
    if phase.is_review() {
        return Err("a reviewer does not say whether the run is done".into());
    }
    let Some(done) = entry["done"].as_bool() else {
        return Err("`done` is true or false".into());
    };
    let left = match &entry["left"] {
        Value::Null => None,
        Value::String(s) => Some(s.trim()).filter(|s| !s.is_empty()),
        _ => return Err("`left` is a string".into()),
    };
    match (done, left) {
        (false, None) => return Err("when not done, `left` says what is left".into()),
        (true, Some(_)) => {
            return Err("with something `left` it is not done: say `done: false`".into());
        }
        _ => {}
    }
    Ok(Stated {
        done,
        left: left.map(|l| l.chars().take(LEFT_CHARS).collect()),
        head,
        session,
        at_ms,
    })
}

impl Stated {
    /// Whether it still holds once a turn ended. "Done" holds while the
    /// work is as it was; "not done" is about the turn it was said in.
    fn holds(&self, left: &Left) -> bool {
        let this_turn = self.session == left.session;
        if self.done {
            self.head == left.head && (this_turn || left.clean)
        } else {
            this_turn
        }
    }
}

impl Completion {
    /// Something from outside moves the run on (an answer, a word, a
    /// retry): what it was resumed for before no longer counts.
    pub fn outside(&mut self) {
        self.hold = None;
        self.resumed = 0;
        self.asked = false;
        self.waits = 0;
    }

    /// It was sent back: what its agent said of the work no longer holds.
    pub fn sent_back(&mut self) {
        self.outside();
        self.stated = None;
        self.waiting.clear();
    }

    /// It goes on at another computer: its jobs stayed behind.
    pub fn moved(&mut self) {
        self.waiting.clear();
        self.told.clear();
    }

    /// The agent ended a turn, leaving `left`.
    pub fn turn_ended(&mut self, left: Left) -> Next {
        self.hold = None;
        if !self.stated.as_ref().is_some_and(|s| s.holds(&left)) {
            self.stated = None;
        }
        let done = self.stated.as_ref().map(|s| s.done);
        // What it was already waiting for and was not told of counts too. A
        // server it leaves on is no reason to wait once it is done; a build
        // it queued is, whatever it says.
        let mut jobs = left.jobs;
        for job in std::mem::take(&mut self.waiting) {
            if done != Some(true) && !jobs.iter().any(|j| j.id == job.id) {
                jobs.push(job);
            }
        }
        jobs.retain(|j| {
            !self.told.contains(&j.id) && (done != Some(true) || j.kind == JobKind::Slot)
        });
        if !jobs.is_empty() && self.waits < MAX_WAITS {
            self.waits += 1;
            self.waiting = jobs;
            return Next::Wait;
        }
        match done {
            Some(true) if jobs.is_empty() => Next::Check,
            Some(_) if jobs.is_empty() && self.resumed < MAX_RESUMES => {
                self.resumed += 1;
                Next::Finish
            }
            None if jobs.is_empty() && !self.asked => {
                self.asked = true;
                Next::Ask
            }
            None if jobs.is_empty() => self.stop(HoldKind::Unconfirmed),
            _ => self.stop(HoldKind::Unfinished),
        }
    }

    /// Stop for a decision.
    pub fn stop(&mut self, kind: HoldKind) -> Next {
        let hold = Hold {
            kind,
            why: match kind {
                HoldKind::Unfinished => {
                    "unfinished: its agent stopped before it was done".to_owned()
                }
                HoldKind::Unconfirmed => {
                    "unconfirmed: its agent did not say whether it is done".to_owned()
                }
            },
        };
        self.hold = Some(hold.clone());
        Next::Hold(hold)
    }

    /// Why it waits, while it does.
    pub fn waiting_words(&self) -> String {
        let jobs: Vec<String> = self.waiting.iter().map(Job::words).collect();
        format!("waiting on {}", jobs.join(", "))
    }
}

/// Whether `run` is between turns, waiting on a job its agent left.
pub fn waits_on_job(run: &Run) -> bool {
    matches!(run.state, RunState::Working | RunState::Fixing)
        && run.phase.is_none()
        && run.pending.is_none()
        && run
            .completion
            .as_ref()
            .is_some_and(|c| !c.waiting.is_empty())
}

/// Why nothing of `run` may open or merge yet; `None` when its agent is
/// done. A run from before agents were asked has no `completion`, and goes
/// by what it was.
pub fn blocks(run: &Run) -> Option<String> {
    let c = run.completion.as_ref()?;
    if let Some(hold) = &c.hold {
        return Some(hold.why.clone());
    }
    if !c.waiting.is_empty() {
        return Some(c.waiting_words());
    }
    match &c.stated {
        Some(s) if s.done => None,
        Some(_) => Some("its agent says it is not done".into()),
        None => Some("its agent has not said it is done".into()),
    }
}

/// How an agent says whether it is done. `command` is for one without
/// Dispatch's tools: what records it from a shell.
pub fn how(command: Option<&str>) -> String {
    match command {
        None => "call `record_done` with `done: true` only when the task is finished, committed \
                 and checked, else with `done: false` and what is `left`"
            .into(),
        Some(c) => format!(
            "run `{c} '{{\"kind\":\"status\",\"entry\":{{\"done\":true}}}}'` only when the task \
             is finished, committed and checked, else `{c} \
             '{{\"kind\":\"status\",\"entry\":{{\"done\":false,\"left\":\"<what is left>\"}}}}'`"
        ),
    }
}

/// The next turn's prompt for an agent that said it is not done.
pub fn finish_prompt(left: Option<&str>, how: &str) -> String {
    let left = left.map_or_else(String::new, |l| {
        format!(" You gave this as left:\n\n{}\n\n", crate::text::block(l))
    });
    format!(
        "# Go on\n\nYou said you are not done, and nothing you started still runs.{left} Finish \
         it now. Then, as your last step, {how}.\n"
    )
}

/// The next turn's prompt for an agent that did not say.
pub fn ask_prompt(how: &str) -> String {
    format!(
        "# Are you done?\n\nYour turn ended and you did not say whether the task is done. Nothing \
         you started still runs. If something is left, do it now. Then, as your last step, \
         {how}.\n"
    )
}

/// The next turn's prompt once the jobs it left are over.
pub fn jobs_prompt(ends: &[(Job, End)], how: &str) -> String {
    let ends: Vec<String> = ends
        .iter()
        .map(|(job, end)| format!("- {}", job.ended(end)))
        .collect();
    format!(
        "# What you were waiting on\n\n{}\n\nGo on from there. As your last step, {how}.\n",
        ends.join("\n")
    )
}
