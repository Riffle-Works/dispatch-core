//! A run, where it is, and the rules that move it on. Pure: the pipeline
//! asks [`advance`] what a finished step means and does what it says.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::worktree::Worktree;

/// Where a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// Its worktree and terminal are being set up.
    Starting,
    /// The agent is working on the task.
    Working,
    /// A separate review of the diff is running.
    Reviewing,
    /// The agent is fixing what review or verify found.
    Fixing,
    /// The project's verify steps are running against the worktree.
    Verifying,
    /// Reviewed and verified; waiting for a person to merge it.
    Ready,
    /// In the merge queue.
    Queued,
    /// Being rebased, verified and landed.
    Merging,
    /// On the origin branch; the task is closed.
    Landed,
    /// The agent failed, or a step could not run.
    Failed,
    /// Stopped by a person or by a cap.
    Stopped,
    /// The loop gave up; a person has the task.
    NeedsPerson,
    /// The agent asked its person something and ended its turn; it goes on,
    /// resumed with the answer, once every question in `asked` is answered.
    Waiting,
}

impl RunState {
    /// Whether nothing more happens to the run on its own.
    pub fn is_over(self) -> bool {
        matches!(
            self,
            RunState::Landed | RunState::Failed | RunState::Stopped | RunState::NeedsPerson
        )
    }
}

/// Which agent session the run's terminal holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The agent doing the task (round 0).
    Work,
    /// A separate agent reviewing the diff, read-only.
    Review,
    /// The same agent, resumed, fixing findings (rounds 1 and up).
    Fix,
    /// The same agent, resumed with its person's answers to what it asked.
    Answer,
}

/// How an agent CLI is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Adapter {
    /// `claude -p` with stream-json in and out.
    Claude,
    /// `codex app-server`, JSON-RPC over stdio.
    Codex,
    /// "Run this prompt and exit": no gates, no cost, no resume.
    OneShot,
}

/// Who answers a tool call that needs permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Every call the agent asks about goes to a person.
    Manual,
    /// Edits in the worktree are allowed; other asks go to a person.
    AcceptEdits,
    /// Nothing is asked, except what the floor holds (force-push, publish).
    BypassPermissions,
}

impl Mode {
    /// Whether this mode can need a person to answer a gate.
    pub fn needs_gates(self) -> bool {
        self != Mode::BypassPermissions
    }

    /// The word Claude Code's `--permission-mode` takes.
    pub fn claude_word(self) -> &'static str {
        match self {
            Mode::Manual => "manual",
            Mode::AcceptEdits => "acceptEdits",
            Mode::BypassPermissions => "bypassPermissions",
        }
    }
}

/// Spend and turn warnings for one run, across all its rounds. Reaching
/// one posts a notice on the task once; the run keeps going.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Caps {
    pub max_usd: Option<f64>,
    pub max_turns: Option<u32>,
}

/// A run: one task's attempt, from dispatch to landing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    /// Stable id, such as `r-3f9a1c2b`. It holds the task's claim.
    pub id: String,
    pub project: String,
    pub task: String,
    /// The agent's name: `claude`, `codex`, or a one-shot preset.
    pub agent: String,
    pub adapter: Adapter,
    pub mode: Mode,
    pub worktree: Worktree,
    pub state: RunState,
    /// The agent session the run's terminal holds now, while one runs.
    pub phase: Option<Phase>,
    /// 0 for the first attempt, then one per fix round.
    pub round: u32,
    /// The session (terminal) of the current phase.
    pub session: Option<String>,
    /// The agent's own session or thread id, to resume it.
    pub agent_session: Option<String>,
    /// Spend so far, in dollars, as the agent reported it.
    pub cost_usd: f64,
    pub turns: u32,
    pub tokens: u64,
    pub caps: Caps,
    /// The files the run is expected to write: the task's declared files,
    /// plus every file it has written since that they did not cover.
    /// Advisory: they show other tasks where merges may conflict.
    pub writes: Vec<String>,
    /// Why the run stopped, failed, went to a person or is waiting.
    pub reason: Option<String>,
    /// While `waiting`: the blocking questions (their message ids) it asked
    /// and waits on.
    #[serde(default)]
    pub asked: Vec<String>,
    /// Tools a person approved for the rest of the run.
    pub approved_tools: Vec<String>,
    /// The landed commit, once landed.
    pub landed: Option<String>,
    /// The base it landed on: the commit its rebased commits sit on, so
    /// its changes can be shown once its worktree is gone.
    #[serde(default)]
    pub landed_base: Option<String>,
    /// What the pipeline has yet to do for it; kept so a restart picks it up.
    pub pending: Option<Action>,
    /// What each agent session reported, behind `costUsd`, `turns` and
    /// `tokens`.
    pub usage: Usages,
    /// The model, for agents that take one.
    pub model: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// What one agent session reported using, in total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub cost_usd: f64,
    pub turns: u32,
    /// The context's size at the session's latest model call.
    pub tokens: u64,
}

/// Usage by agent session. The work and fix rounds are one resumed
/// conversation, whose totals each report repeats; every review is its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usages {
    pub work: Usage,
    /// Reviews that ended.
    pub reviews: Usage,
    /// The review running now.
    pub review: Usage,
}

impl Usages {
    pub fn total(&self) -> Usage {
        Usage {
            cost_usd: self.work.cost_usd + self.reviews.cost_usd + self.review.cost_usd,
            turns: self.work.turns + self.reviews.turns + self.review.turns,
            tokens: self.work.tokens + self.reviews.tokens + self.review.tokens,
        }
    }

    /// The running review ended: fold it into the finished ones.
    pub fn close_review(&mut self) {
        self.reviews.cost_usd += self.review.cost_usd;
        self.reviews.turns += self.review.turns;
        self.reviews.tokens += self.review.tokens;
        self.review = Usage::default();
    }
}

/// Dollars for a person: two decimals, or up to four below a dollar so a
/// small spend never reads as a round cent ($0.0167, $0.005, $0.25, $1.00).
pub fn usd(x: f64) -> String {
    if x == 0.0 || x.abs() >= 1.0 {
        return format!("${x:.2}");
    }
    let four = format!("{x:.4}");
    let trimmed = four.trim_end_matches('0');
    let decimals = trimmed.split('.').nth(1).map_or(0, str::len);
    if decimals < 2 {
        format!("${x:.2}")
    } else {
        format!("${trimmed}")
    }
}

/// The caps a run's spend has reached, each with a stable key (so its
/// notice is posted once) and what to tell a person. A cap only warns:
/// nothing stops, pauses or fails when one is reached.
pub fn reached(total: Usage, caps: Caps) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(max) = caps.max_usd
        && total.cost_usd >= max
    {
        out.push((
            "cap-usd",
            format!(
                "has spent {}, past its {} spend warning",
                usd(total.cost_usd),
                usd(max)
            ),
        ));
    }
    if let Some(max) = caps.max_turns
        && total.turns >= max
    {
        out.push((
            "cap-turns",
            format!(
                "has taken {} turns, past its {max}-turn warning",
                total.turns
            ),
        ));
    }
    out
}

/// What finished, for [`advance`].
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// An agent phase ended; `ok` when it finished its turn cleanly.
    AgentDone { ok: bool, reason: Option<String> },
    /// The agent ended its turn cleanly while blocking questions it asked
    /// (their message ids) are unanswered.
    Asked { questions: Vec<String> },
    /// Every question a waiting run asked is answered.
    Answered,
    /// Its person said something to the agent between turns.
    PersonSaid,
    /// Review ended with this many findings that block the merge.
    Reviewed { blocking: usize },
    /// The verify steps ran.
    Verified { ok: bool, failed: Option<String> },
    /// A person approved the merge.
    Approved,
    /// The merge queue landed it.
    Landed,
    /// The merge queue could not rebase it cleanly.
    Conflict { files: Vec<String> },
}

/// What the pipeline does next.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", tag = "do")]
pub enum Action {
    Nothing,
    Review,
    /// Resume the agent with what to fix, as round `round`.
    Fix {
        round: u32,
        why: String,
    },
    /// Read the finished review's findings and add the runner's own checks.
    Judge,
    Verify,
    /// Rebase, verify and land it (the merge queue's turn for this run).
    Merge,
    /// The run stopped: say why on the task and free its claim.
    Release {
        why: String,
    },
    /// Close the task and remove the worktree.
    Close,
    /// Hand the task to a person, saying why.
    ToPerson {
        why: String,
    },
    /// Resume the agent with its person's answers (the phase's prompt).
    Resume,
}

/// The settings [`advance`] needs.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub fix_cap: u32,
    /// Land on green without a person (rung 4).
    pub auto_merge: bool,
}

/// The next state and action once `step` happened to `run`.
pub fn advance(run: &Run, step: &Step, policy: Policy) -> (RunState, Action) {
    let send_back = |why: String| {
        if run.round < policy.fix_cap {
            (
                RunState::Fixing,
                Action::Fix {
                    round: run.round + 1,
                    why,
                },
            )
        } else {
            let why = format!(
                "the fix loop stopped at its limit of {} rounds: {why}",
                policy.fix_cap
            );
            (RunState::NeedsPerson, Action::ToPerson { why })
        }
    };
    match (run.state, step) {
        (RunState::Working | RunState::Fixing, Step::AgentDone { ok: true, .. }) => {
            (RunState::Reviewing, Action::Review)
        }
        // Waiting is not a failure and spends no fix round: the agent goes
        // on where it was once answered.
        (RunState::Working | RunState::Fixing, Step::Asked { questions })
            if !questions.is_empty() =>
        {
            (RunState::Waiting, Action::Nothing)
        }
        // A person's word between turns resumes the agent as an answer does;
        // a ready run whose agent changes things goes back through review.
        (RunState::Waiting, Step::Answered)
        | (RunState::Waiting | RunState::Ready, Step::PersonSaid)
            if run.round == 0 =>
        {
            (RunState::Working, Action::Resume)
        }
        (RunState::Waiting, Step::Answered)
        | (RunState::Waiting | RunState::Ready, Step::PersonSaid) => {
            (RunState::Fixing, Action::Resume)
        }
        (
            RunState::Working | RunState::Fixing | RunState::Reviewing,
            Step::AgentDone { ok: false, .. },
        ) => (RunState::Failed, Action::Nothing),
        (RunState::Reviewing, Step::Reviewed { blocking: 0 }) => {
            (RunState::Verifying, Action::Verify)
        }
        (RunState::Reviewing, Step::Reviewed { blocking }) => {
            send_back(format!("review found {blocking} blocking finding(s)"))
        }
        (RunState::Verifying | RunState::Merging, Step::Verified { ok: false, failed }) => {
            send_back(format!(
                "verify step `{}` failed",
                failed.as_deref().unwrap_or("?")
            ))
        }
        (RunState::Verifying, Step::Verified { ok: true, .. }) if policy.auto_merge => {
            (RunState::Queued, Action::Merge)
        }
        (RunState::Verifying, Step::Verified { ok: true, .. }) => {
            (RunState::Ready, Action::Nothing)
        }
        (RunState::Ready, Step::Approved) => (RunState::Queued, Action::Merge),
        (RunState::Merging, Step::Landed) => (RunState::Landed, Action::Close),
        (RunState::Merging, Step::Conflict { files }) => send_back(format!(
            "it no longer applies to its base: conflicts in {}",
            files.join(", ")
        )),
        (state, _) => (state, Action::Nothing),
    }
}

#[cfg(test)]
mod usd_tests {
    use super::usd;

    #[test]
    fn small_spends_read_as_themselves() {
        assert_eq!(usd(0.016_652), "$0.0167");
        assert_eq!(usd(0.005), "$0.005");
        assert_eq!(usd(0.25), "$0.25");
        assert_eq!(usd(0.1), "$0.10");
        assert_eq!(usd(1.0), "$1.00");
        assert_eq!(usd(0.0), "$0.00");
    }
}
