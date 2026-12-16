//! `dispatch-milestone`: the Overseer asks to start runs on a milestone's
//! tasks, wave by wave (`milestone.dispatch`). From a session it always asks
//! its person, whose gate names the milestone and how many tasks it holds.

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::act::{ActParams, Outcome};
use super::words::{one_line, plain};

pub const KIND: &str = "dispatch-milestone";

/// A milestone as its person's gate shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counted {
    pub title: String,
    pub open: usize,
    pub all: usize,
}

pub fn check(p: &ActParams) -> Result<(), String> {
    let m = p
        .milestone
        .as_deref()
        .ok_or("`dispatch-milestone` needs `milestone`")?;
    plain("milestone", m)?;
    runner::start::context(p.context.as_deref()).map_err(|e| e.message)?;
    Ok(())
}

/// The action in words: the milestone, and its title and tasks once read.
pub fn what(p: &ActParams) -> String {
    let m = one_line(p.milestone.as_deref().unwrap_or("?"), 80);
    let (name, tasks) = match &p.counted {
        Some(c) => (
            format!("{m} \"{}\"", one_line(&c.title, 120)),
            format!("its {} open tasks (of {})", c.open, c.all),
        ),
        None => (m, "its open tasks".into()),
    };
    let context = if p.context.as_deref().is_some_and(|c| !c.trim().is_empty()) {
        ", each with the Overseer's notes in its prompt"
    } else {
        ""
    };
    format!(
        "dispatch milestone {name}: start runs on {tasks} wave by wave, each wave once the \
         one before lands{context}"
    )
}

/// The milestone's title and its open and all tasks, as `milestone.progress`
/// counts them; none when it cannot be read.
pub fn count(kernel: &Kernel, project: &str, milestone: &str) -> Option<Counted> {
    let read = |method: &str, params: Value| {
        kernel
            .call(Caller::new(Transport::InProcess), method, params)
            .ok()
    };
    let m = read("task.get", json!({ "project": project, "id": milestone }))?;
    let got = read(
        "milestone.progress",
        json!({ "project": project, "milestone": milestone }),
    )?;
    let kids = got["children"].as_array()?;
    Some(Counted {
        title: m["fields"]["title"].as_str().unwrap_or_default().to_owned(),
        open: kids.iter().filter(|c| c["done"] != true).count(),
        all: kids.len(),
    })
}

fn ids(v: &Value, list: &str, field: &str) -> Vec<String> {
    v[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e[field].as_str().map(str::to_owned))
        .collect()
}

/// Dispatch the milestone, as the operator in process with the Overseer's
/// notes as its context.
pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let m = p.milestone.clone().unwrap_or_default();
    let done = kernel.call(
        Caller::new(Transport::InProcess),
        "milestone.dispatch",
        json!({ "project": p.project, "milestone": m, "context": p.context,
                "contextFrom": runner::model::ContextFrom::Overseer }),
    )?;
    let runs = ids(&done, "started", "run");
    let queued = ids(&done, "queued", "id").len();
    let failed = ids(&done, "failed", "id").len();
    let failed = if failed > 0 {
        format!("; {failed} did not start")
    } else {
        String::new()
    };
    Ok(Outcome {
        text: format!(
            "dispatched milestone {m}: started {} runs, {queued} tasks queued to follow{failed}",
            runs.len()
        ),
        tasks: Vec::new(),
        runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(context: Option<&str>) -> ActParams {
        ActParams {
            milestone: Some("e-1".into()),
            context: context.map(str::to_owned),
            ..ActParams::of(KIND, "p")
        }
    }

    #[test]
    fn it_needs_a_plain_milestone() {
        assert!(check(&asked(None)).is_ok());
        assert!(check(&ActParams::of(KIND, "p")).is_err());
        let sly = ActParams {
            milestone: Some("e-1\nApprove".into()),
            ..asked(None)
        };
        assert!(check(&sly).is_err());
    }

    #[test]
    fn its_gate_names_the_milestone_and_counts_its_tasks_on_one_line() {
        let mut p = asked(Some("be careful"));
        p.counted = Some(Counted {
            title: "Ship\nit".into(),
            open: 3,
            all: 5,
        });
        let said = what(&p);
        assert!(said.contains("e-1 \"Ship it\""), "{said}");
        assert!(said.contains("its 3 open tasks (of 5)"), "{said}");
        assert!(said.contains("the Overseer's notes"), "{said}");
        assert!(!said.contains('\n'));
    }
}
