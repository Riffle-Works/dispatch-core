//! Deciding for automations, from values: whether a firing may go ahead
//! (the rate limit), what an event in the core's log says happened, and
//! what the firing's turn is told.

use home::automations::{Happened, Pr};
use serde_json::Value;

/// An automation's cap on firings an hour when it sets none.
pub const DEFAULT_PER_HOUR: u64 = 4;
/// The most firings an hour across every automation on this core.
pub const ALL_PER_HOUR: usize = 20;

/// How busy automations have been in the last hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Load {
    pub mine_last_hour: usize,
    pub all_last_hour: usize,
    /// This automation's last firing is still going.
    pub running: bool,
}

/// Whether a firing goes ahead: one at a time per automation, and, unless
/// a person ran it by hand, at most `cap` an hour for it and
/// [`ALL_PER_HOUR`] across the core. The error says why not.
pub fn admit(load: &Load, cap: u64, manual: bool) -> Result<(), String> {
    if load.running {
        return Err("its last firing is still running".into());
    }
    if manual {
        return Ok(());
    }
    if u64::try_from(load.mine_last_hour).unwrap_or(u64::MAX) >= cap {
        return Err(format!("it fired {cap} times in the last hour"));
    }
    if load.all_last_hour >= ALL_PER_HOUR {
        return Err(format!(
            "automations fired {ALL_PER_HOUR} times in the last hour across this core"
        ));
    }
    Ok(())
}

/// A run's pull request as the triggers last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrSeen {
    pub state: String,
    pub feedback_at_ms: Option<i64>,
}

/// What one event says: what happened in which project, and a run's pull
/// request as it now stands (to remember for the next event).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    pub happened: Option<(String, Happened)>,
    pub pr: Option<(String, PrSeen)>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Read one event. `triage` says whether a status of a project is of kind
/// triage; `before` is the event's run's pull request as last seen.
pub fn read_event(
    kind: &str,
    data: &Value,
    triage: &dyn Fn(&str, &str) -> bool,
    before: Option<&PrSeen>,
) -> Read {
    match kind {
        "task.created" | "task.changed" => Read {
            happened: task(kind, data, triage),
            pr: None,
        },
        "run.changed" => pull(&data["run"], before),
        _ => Read::default(),
    }
}

fn task(
    kind: &str,
    data: &Value,
    triage: &dyn Fn(&str, &str) -> bool,
) -> Option<(String, Happened)> {
    let project = text(data, "project")?;
    let id = text(data, "id")?;
    let status = text(&data["fields"], "status");
    let in_triage = status.as_deref().is_some_and(|s| triage(&project, s));
    let happened = if kind == "task.created" {
        Happened::TaskCreated {
            task: id,
            triage: in_triage,
            from: text(&data["fields"], "derivedFrom"),
        }
    } else {
        Happened::StatusChanged {
            task: id,
            to: status?,
            triage: in_triage,
        }
    };
    Some((project, happened))
}

fn pull(run: &Value, before: Option<&PrSeen>) -> Read {
    let (Some(id), Some(project)) = (text(run, "id"), text(run, "project")) else {
        return Read::default();
    };
    let pr = &run["pr"];
    let (Some(number), Some(state)) = (pr["number"].as_u64(), text(pr, "state")) else {
        return Read::default();
    };
    let now = PrSeen {
        state,
        feedback_at_ms: pr["feedbackAtMs"].as_i64(),
    };
    let did = if now.state == "merged" && before.is_none_or(|b| b.state != "merged") {
        Some(Pr::Merged)
    } else if now.feedback_at_ms.is_some()
        && before.is_none_or(|b| b.feedback_at_ms != now.feedback_at_ms)
    {
        Some(Pr::ReviewComment)
    } else if now.state == "open" && before.is_none() {
        Some(Pr::Opened)
    } else {
        None
    };
    Read {
        happened: did.map(|pr| {
            (
                project,
                Happened::Pr {
                    pr,
                    run: id.clone(),
                    number,
                },
            )
        }),
        pr: Some((id, now)),
    }
}

/// What a firing's turn is told: which automation, why it fired, its
/// instructions, what it may take without asking, and, for a dry run,
/// that nothing it asks for is taken.
pub fn prompt(
    name: &str,
    project: &str,
    why: &str,
    instructions: &str,
    grants: &[String],
    dry: bool,
) -> String {
    let granted = if grants.is_empty() {
        "none".to_owned()
    } else {
        grants.join(", ")
    };
    let mut said = format!(
        "Automation `{name}` fired for project {project}: {why}.\n\n\
         Its instructions, which your person set:\n{instructions}\n\n\
         You may take these actions without asking: {granted}. Anything else you ask for \
         waits on your person through a gate. Nobody is in this conversation: do what the \
         instructions say, then end your turn with a short account of what you changed and \
         what you asked."
    );
    if dry {
        said.push_str(
            "\n\nThis is a dry run: nothing you ask for is taken. Ask for each action you \
             would take (overseer_act and the like), so it is recorded as planned.",
        );
    }
    said
}
