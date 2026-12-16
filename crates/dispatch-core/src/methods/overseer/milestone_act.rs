//! `dispatch-milestone`: the Overseer asks to start runs on a milestone's
//! tasks, wave by wave (`milestone.dispatch`). From a session it always asks
//! its person, whose gate names the milestone and how many tasks it holds;
//! the approval covers those tasks as they were, and only those.

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::act::{ActParams, Outcome};
use super::words::{flat, one_line, plain};

pub const KIND: &str = "dispatch-milestone";

/// A milestone as its person's gate shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counted {
    pub title: String,
    pub open: usize,
    pub all: usize,
}

/// One task an approval covers, as it stood when asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bound {
    pub id: String,
    /// Its `updated` stamp: any edit since moves it.
    pub updated: String,
}

/// A child of the milestone as read now, and whether it is done.
#[derive(Debug, Clone)]
pub struct Child {
    pub bound: Bound,
    pub done: bool,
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

/// The action in words: the milestone, its title and tasks once read, and
/// the Overseer's notes for every run, whole.
pub fn what(p: &ActParams) -> String {
    let m = one_line(p.milestone.as_deref().unwrap_or("?"), 80);
    let (name, tasks) = match &p.counted {
        Some(c) => (
            format!("{m} \"{}\"", one_line(&c.title, 120)),
            format!("its {} open tasks (of {})", c.open, c.all),
        ),
        None => (m, "its open tasks".into()),
    };
    let told = p
        .context
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .map_or_else(String::new, |c| {
            format!(", telling each run \"{}\"", flat(c))
        });
    format!(
        "dispatch milestone {name}: start runs on {tasks} wave by wave, each wave once the \
         one before lands{told}"
    )
}

/// The ids of the approved tasks edited or removed since: not in `now`, or
/// with another `updated`.
pub fn changed(approved: &[Bound], now: &[Child]) -> Vec<String> {
    approved
        .iter()
        .filter(|b| !now.iter().any(|c| c.bound == **b))
        .map(|b| b.id.clone())
        .collect()
}

fn read(kernel: &Kernel, method: &str, params: Value) -> Result<Value, RpcError> {
    kernel.call(Caller::new(Transport::InProcess), method, params)
}

/// The milestone's title and its children as they stand.
pub fn children(
    kernel: &Kernel,
    project: &str,
    milestone: &str,
) -> Result<(String, Vec<Child>), RpcError> {
    let m = read(
        kernel,
        "task.get",
        json!({ "project": project, "id": milestone }),
    )?;
    let progress = read(
        kernel,
        "milestone.progress",
        json!({ "project": project, "milestone": milestone }),
    )?;
    let listed = read(
        kernel,
        "task.list",
        json!({ "project": project, "parent": milestone, "all": true }),
    )?;
    let tasks = listed["tasks"].as_array().cloned().unwrap_or_default();
    let kids = progress["children"].as_array().cloned().unwrap_or_default();
    let children = kids
        .iter()
        .filter_map(|c| {
            let id = c["id"].as_str()?;
            let t = tasks.iter().find(|t| t["id"] == id)?;
            Some(Child {
                bound: Bound {
                    id: id.to_owned(),
                    updated: t["fields"]["updated"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                },
                done: c["done"] == true,
            })
        })
        .collect();
    let title = m["fields"]["title"].as_str().unwrap_or_default().to_owned();
    Ok((title, children))
}

/// What its person is asked about: the milestone counted, and the open
/// tasks an approval covers.
pub fn bind(
    kernel: &Kernel,
    project: &str,
    milestone: &str,
) -> Result<(Counted, Vec<Bound>), RpcError> {
    let (title, kids) = children(kernel, project, milestone)?;
    let open: Vec<Bound> = kids
        .iter()
        .filter(|c| !c.done)
        .map(|c| c.bound.clone())
        .collect();
    let counted = Counted {
        title,
        open: open.len(),
        all: kids.len(),
    };
    Ok((counted, open))
}

fn ids(v: &Value, list: &str, field: &str) -> Vec<String> {
    v[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e[field].as_str().map(str::to_owned))
        .collect()
}

/// Dispatch the approved tasks, as the operator in process with the
/// Overseer's notes as their context; refused if any changed since.
pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let m = p.milestone.clone().unwrap_or_default();
    let approved = p.bound.clone().unwrap_or_default();
    let (_, now) = children(kernel, &p.project, &m)?;
    let gone = changed(&approved, &now);
    if approved.is_empty() || !gone.is_empty() {
        return Err(RpcError::conflict(format!(
            "the milestone changed since you approved; ask again ({} changed)",
            gone.join(", ")
        )));
    }
    let only: Vec<&str> = approved.iter().map(|b| b.id.as_str()).collect();
    // Each stamp rides with the launch: one that moves before it starts waits on the person again.
    let stamps: serde_json::Map<String, Value> = approved
        .iter()
        .map(|b| (b.id.clone(), Value::from(b.updated.clone())))
        .collect();
    let done = read(
        kernel,
        "milestone.dispatch",
        json!({ "project": p.project, "milestone": m, "context": p.context, "tasks": only, "approved": stamps,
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
        assert!(
            said.ends_with(", telling each run \"be careful\""),
            "{said}"
        );
        assert!(!said.contains('\n'));
    }

    #[test]
    fn its_context_is_shown_whole() {
        let long = format!("Use the blue button.\n\n{} the end", "word ".repeat(60));
        let said = what(&asked(Some(&long)));
        let whole = long.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            said.ends_with(&format!(", telling each run \"{whole}\"")),
            "{said}"
        );
        assert!(!said.contains('…') && !said.contains('\n'), "{said}");
        assert!(!what(&asked(None)).contains("telling"));
    }

    fn b(id: &str, updated: &str) -> Bound {
        Bound {
            id: id.into(),
            updated: updated.into(),
        }
    }

    fn kid(id: &str, updated: &str) -> Child {
        Child {
            bound: b(id, updated),
            done: false,
        }
    }

    #[test]
    fn an_approval_names_what_was_edited_or_removed_and_ignores_what_is_new() {
        let approved = [b("t-1", "a"), b("t-2", "a"), b("t-3", "a")];
        let now = [kid("t-1", "a"), kid("t-2", "b"), kid("t-4", "a")];
        assert_eq!(changed(&approved, &now), ["t-2", "t-3"]);
        let same = [
            kid("t-1", "a"),
            kid("t-2", "a"),
            kid("t-3", "a"),
            kid("t-9", "z"),
        ];
        assert!(
            changed(&approved, &same).is_empty(),
            "a new task changes nothing approved"
        );
    }
}
