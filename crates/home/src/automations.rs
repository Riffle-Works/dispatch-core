//! Automations: the `automation` collection. An automation starts an
//! Overseer turn with its instructions when its trigger fires: on a cron
//! schedule, or when a task, a pull request or a Slack message does
//! something. The turn may take only the actions its `grants` name without
//! asking; anything else asks the person as any turn of the Overseer's own
//! does.
//!
//! An automation is `{name, trigger, instructions, grants?, enabled?,
//! maxPerHour?, template?}`. A trigger is one of:
//!
//! - `{ "on": "schedule", "cron": "0 2 * * *" }`, read in UTC ([`Cron`]);
//! - `{ "on": "task.created" }`, `{ "on": "task.triage" }` (a task entered
//!   a status of kind `triage`), `{ "on": "task.status", "to"?: "done" }`;
//! - `{ "on": "pr.opened" }`, `{ "on": "pr.reviewComment" }`,
//!   `{ "on": "pr.merged" }`, for a run's pull request;
//! - `{ "on": "slack.message", "channel"?: "C…" }`: a message the Slack
//!   gateway made a task of.
//!
//! Deciding here takes values; the core reads the events and fires.

mod cron;

use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, basic};
use crate::rules::Board;

pub use cron::Cron;

pub const KINDS: &[Kind] = &[Kind {
    name: "automation",
    lane: "P",
    decide,
}];

/// The most firings an automation may ask for in an hour.
pub const MAX_PER_HOUR: u64 = 60;
/// The longest instructions an automation holds.
const MAX_INSTRUCTIONS: usize = 8_000;

/// What starts an automation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    Schedule(Cron),
    TaskCreated,
    TaskTriage,
    TaskStatus { to: Option<String> },
    Pr(Pr),
    SlackMessage { channel: Option<String> },
}

/// What a run's pull request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pr {
    Opened,
    ReviewComment,
    Merged,
}

/// Something that happened in a project, as the core read it from its
/// events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Happened {
    /// A task was made; `triage` when its status is of kind triage, and
    /// `from` its `derivedFrom` (`slack:<channel>/<ts>` for Slack).
    TaskCreated {
        task: String,
        triage: bool,
        from: Option<String>,
    },
    /// A task's status changed to `to`.
    StatusChanged {
        task: String,
        to: String,
        triage: bool,
    },
    Pr {
        pr: Pr,
        run: String,
        number: u64,
    },
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

impl Trigger {
    pub fn from_value(v: &Value) -> Result<Trigger, String> {
        if !v.is_object() {
            return Err(
                "an automation's trigger is an object such as {\"on\": \"pr.merged\"}".into(),
            );
        }
        Ok(match v.get("on").and_then(Value::as_str) {
            Some("schedule") => {
                let line = text(v, "cron").ok_or("a schedule trigger needs a `cron` line")?;
                Trigger::Schedule(Cron::parse(line)?)
            }
            Some("task.created") => Trigger::TaskCreated,
            Some("task.triage") => Trigger::TaskTriage,
            Some("task.status") => Trigger::TaskStatus {
                to: text(v, "to").map(str::to_owned),
            },
            Some("pr.opened") => Trigger::Pr(Pr::Opened),
            Some("pr.reviewComment") => Trigger::Pr(Pr::ReviewComment),
            Some("pr.merged") => Trigger::Pr(Pr::Merged),
            Some("slack.message") => Trigger::SlackMessage {
                channel: text(v, "channel").map(str::to_owned),
            },
            other => {
                return Err(format!(
                    "`{}` is not a trigger; use schedule, task.created, task.triage, \
                     task.status, pr.opened, pr.reviewComment, pr.merged or slack.message",
                    other.unwrap_or_default()
                ));
            }
        })
    }

    /// Whether `happened` fires this trigger. A schedule fires on the
    /// clock only ([`Cron::due`]).
    pub fn matches(&self, happened: &Happened) -> bool {
        match (self, happened) {
            (Trigger::TaskCreated, Happened::TaskCreated { .. }) => true,
            (
                Trigger::TaskTriage,
                Happened::TaskCreated { triage, .. } | Happened::StatusChanged { triage, .. },
            ) => *triage,
            (Trigger::TaskStatus { to }, Happened::StatusChanged { to: now, .. }) => {
                to.as_ref().is_none_or(|t| t.eq_ignore_ascii_case(now))
            }
            (Trigger::Pr(want), Happened::Pr { pr, .. }) => want == pr,
            (Trigger::SlackMessage { channel }, Happened::TaskCreated { from, .. }) => {
                let Some(slack) = from.as_deref().and_then(|f| f.strip_prefix("slack:")) else {
                    return false;
                };
                let posted_in = slack.split('/').next().unwrap_or_default();
                channel.as_ref().is_none_or(|c| c == posted_in)
            }
            _ => false,
        }
    }
}

impl Happened {
    /// The task it happened to, if a task.
    pub fn task(&self) -> Option<&str> {
        match self {
            Happened::TaskCreated { task, .. } | Happened::StatusChanged { task, .. } => Some(task),
            Happened::Pr { .. } => None,
        }
    }

    /// One line naming what happened, for the turn and its history.
    pub fn describe(&self) -> String {
        match self {
            Happened::TaskCreated {
                task,
                from: Some(f),
                ..
            } if f.starts_with("slack:") => format!("task {task} was made from a Slack message"),
            Happened::TaskCreated { task, triage, .. } => {
                let into = if *triage { " in triage" } else { "" };
                format!("task {task} was created{into}")
            }
            Happened::StatusChanged { task, to, .. } => format!("task {task} moved to `{to}`"),
            Happened::Pr { pr, run, number } => {
                let did = match pr {
                    Pr::Opened => "was opened",
                    Pr::ReviewComment => "has new review comments",
                    Pr::Merged => "was merged",
                };
                format!("pull request #{number} (run {run}) {did}")
            }
        }
    }
}

/// An automation on its own: a name, instructions, a trigger that parses,
/// grants as a list of action names, and a cap per hour in bounds.
pub fn check(v: &Map<String, Value>) -> Result<(), String> {
    let as_value = |k: &str| v.get(k).unwrap_or(&Value::Null);
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() {
        return Err("an automation needs a name".into());
    }
    let instructions = v.get("instructions").and_then(Value::as_str).unwrap_or("");
    if instructions.trim().is_empty() {
        return Err("an automation needs instructions: what its turn should do".into());
    }
    if instructions.len() > MAX_INSTRUCTIONS {
        return Err(format!(
            "an automation's instructions are at most {MAX_INSTRUCTIONS} bytes"
        ));
    }
    Trigger::from_value(as_value("trigger"))?;
    if let Some(grants) = v.get("grants").filter(|g| !g.is_null()) {
        let ok = grants
            .as_array()
            .is_some_and(|g| g.iter().all(|k| k.as_str().is_some_and(|s| !s.is_empty())));
        if !ok {
            return Err("an automation's grants are a list of action names".into());
        }
    }
    if v.get("enabled")
        .is_some_and(|e| !e.is_boolean() && !e.is_null())
    {
        return Err("an automation's enabled is true or false".into());
    }
    let cap = v.get("maxPerHour").filter(|c| !c.is_null());
    if cap.is_some_and(|c| !c.as_u64().is_some_and(|n| (1..=MAX_PER_HOUR).contains(&n))) {
        return Err(format!("an automation's maxPerHour is 1 to {MAX_PER_HOUR}"));
    }
    for key in ["template", "description"] {
        if v.get(key).is_some_and(|x| !x.is_string() && !x.is_null()) {
            return Err(format!("an automation's {key} is text"));
        }
    }
    Ok(())
}

fn shape(v: &Map<String, Value>) -> Result<(), Refuse> {
    check(v).map_err(Refuse::invalid)
}

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let change = basic(current, op, shape)?;
    if let Change::Put(value) = &change {
        let name = value["name"].as_str().unwrap_or("");
        for (id, other) in at.others() {
            if other.value["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
            {
                return Err(Refuse::conflict(format!(
                    "an automation `{name}` is already `{id}`"
                )));
            }
        }
    }
    Ok(change)
}

/// Every live automation, by id.
pub fn live(board: &Board) -> impl Iterator<Item = (&str, &Item)> {
    board
        .collections
        .get("automation")
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .map(|(id, item)| (id.as_str(), item))
}
