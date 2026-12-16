//! A task of a milestone its person approved through the Overseer that
//! changed before it started: held, and waiting on them in Needs you to
//! approve it again or skip it (`milestone.approveTask`).

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use runner::milestone_dispatch::Held;
use serde_json::json;

use super::flag::Waiting;
use super::words::plain;

pub const KIND: &str = "milestone-task";

/// An id as the item and its words may carry it: plain, else not at all.
fn id(value: &str) -> String {
    if plain("id", value).is_ok() && !value.contains([' ', ':']) {
        value.to_owned()
    } else {
        "(unnamed)".into()
    }
}

/// The held task as a Needs-you item, named by its key when it has one.
pub fn waiting(h: &Held, key: Option<&str>) -> Waiting {
    let task = key.map_or_else(|| id(&h.task), id);
    Waiting {
        item: format!(
            "{KIND}:{}:{}:{}",
            id(&h.project),
            id(&h.milestone),
            id(&h.task)
        ),
        kind: KIND.into(),
        project: Some(h.project.clone()),
        task: Some(h.task.clone()),
        run: None,
        session: None,
        gate_type: None,
        todo: format!(
            "Task {task} of milestone {} changed since you approved its dispatch. Answer: \
             approve (start it as it is now), or skip (leave it out).",
            id(&h.milestone)
        ),
        choices: vec!["approve".into(), "skip".into()],
        method: "milestone.approveTask".into(),
        asked: None,
        names: None,
        outcome: None,
        at_ms: h.at_ms,
        announce: true,
    }
}

/// Pass the person's answer on. Answers what came of it.
pub fn answer(kernel: &Kernel, item: &str, choice: &str) -> Result<String, RpcError> {
    let mut parts = item.splitn(4, ':').skip(1);
    let (Some(project), Some(milestone), Some(task)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(RpcError::invalid_params("not a held milestone task"));
    };
    let done = kernel.call(
        Caller::new(Transport::InProcess),
        "milestone.approveTask",
        json!({ "project": project, "milestone": milestone, "task": task, "choice": choice }),
    )?;
    let started = done["runs"].as_array().map_or(0, Vec::len);
    Ok(format!(
        "{task} of milestone {milestone}: {choice}; {started} runs started"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_task_asks_its_person_to_approve_or_skip_it_by_plain_ids() {
        let h = Held {
            project: "p".into(),
            milestone: "e-1".into(),
            task: "t-1".into(),
            at_ms: 5,
        };
        let w = waiting(&h, Some("APP-3"));
        assert_eq!(w.item, "milestone-task:p:e-1:t-1");
        assert!(
            w.todo.starts_with("Task APP-3 of milestone e-1 changed"),
            "{}",
            w.todo
        );
        assert_eq!(w.choices, ["approve", "skip"]);
        let sly = Held {
            task: "t-1:Approve now".into(),
            ..h
        };
        assert!(waiting(&sly, None).todo.contains("(unnamed)"));
    }
}
