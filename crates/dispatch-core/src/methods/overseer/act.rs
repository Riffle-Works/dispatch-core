//! The Overseer's actions (step 5): requeue, reassign, split a task, start
//! a run. What each needs and says is decided here from values; carrying
//! one out goes through the project's line, where a team-wide action
//! arrives wrapped as `AsLead` so the rules refuse it from a core that
//! does not lead.

use std::collections::BTreeMap;
use std::path::Path;

use home::Command;
use home::model::Fields;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::homes::status_model;
use crate::methods::machine::machine_id;
use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};

/// Who the line records an action as.
const ACTOR: &str = "agent:overseer";

/// One part of a task being split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Part {
    pub title: String,
    pub body: Option<String>,
    /// Paths this part will change.
    pub writes: Option<Vec<String>>,
}

/// An action the Overseer asks to take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ActParams {
    /// `requeue` (release its claim and make it ready again), `reassign`,
    /// `split` or `start-run`.
    pub kind: String,
    /// The project: its id or name.
    pub project: String,
    pub task: String,
    /// For `reassign`: who the task goes to.
    pub assignee: Option<String>,
    /// For `split`: the tasks it becomes, two or more.
    pub parts: Option<Vec<Part>>,
    /// For `start-run`: the agent (`claude` by default).
    pub agent: Option<String>,
    /// Why, for the person deciding.
    pub why: Option<String>,
}

/// Whether an action acts for everyone on the project, so only the lead's
/// Overseer may take it. Starting a run here is this machine's own work.
pub fn team_wide(kind: &str) -> bool {
    matches!(kind, "requeue" | "reassign" | "split")
}

/// A name the action runs on must read exactly as the gate shows it, so
/// it may hold only plain ASCII: letters, digits, `._:@/-` and single
/// spaces between words, at most 80 characters.
pub fn plain(what: &str, value: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._:@/- ".contains(c);
    let ok = !value.is_empty()
        && value.len() <= 80
        && value.chars().all(allowed)
        && value.trim() == value
        && !value.contains("  ");
    if ok {
        Ok(())
    } else {
        Err(format!(
            "`{what}` must be plain ASCII (letters, digits, `._:@/-`, single spaces), at most 80 characters"
        ))
    }
}

/// Refuse an action missing what its kind needs, or naming its targets in
/// a way the person deciding would not see as written.
pub fn check(p: &ActParams) -> Result<(), String> {
    plain("task", &p.task)?;
    for (what, value) in [("assignee", &p.assignee), ("agent", &p.agent)] {
        if let Some(v) = value {
            plain(what, v)?;
        }
    }
    match p.kind.as_str() {
        "requeue" | "start-run" => Ok(()),
        "reassign" if p.assignee.as_deref().is_some_and(|a| !a.trim().is_empty()) => Ok(()),
        "reassign" => Err("`reassign` needs `assignee`".into()),
        "split" if p.parts.as_ref().is_some_and(|parts| parts.len() >= 2) => {
            if p.parts
                .iter()
                .flatten()
                .any(|part| part.title.trim().is_empty())
            {
                Err("each part of a split needs a title".into())
            } else {
                Ok(())
            }
        }
        "split" => Err("`split` needs two or more `parts`".into()),
        other => Err(format!(
            "`{other}` is not an action; use one of: {}",
            super::ACTIONS.join(", ")
        )),
    }
}

/// Characters that change how text reads without being seen: controls,
/// line and paragraph separators, zero-width and bidi marks, and the like.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00AD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F)
}

/// Free text the Overseer wrote, made safe to show a person as one line:
/// hidden characters become spaces, the quote marks the gate wraps its
/// words in become plain quotes, and it is cut short.
pub fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| match c {
            c if hidden(c) => ' ',
            '«' | '»' => '"',
            c => c,
        })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

/// The action in one line, for the person deciding it. Everything the
/// Overseer wrote is flattened; the full action rides in the gate's data.
pub fn summary(p: &ActParams) -> String {
    let short = |s: &str| one_line(s, 80);
    let what = match p.kind.as_str() {
        "requeue" => format!(
            "requeue {}: release its claim and make it ready again",
            short(&p.task)
        ),
        "reassign" => format!(
            "reassign {} to {}",
            short(&p.task),
            short(p.assignee.as_deref().unwrap_or("?"))
        ),
        "split" => {
            let titles: Vec<String> = p
                .parts
                .iter()
                .flatten()
                .map(|part| format!("\"{}\"", short(&part.title)))
                .collect();
            format!("split {} into {}", short(&p.task), titles.join(", "))
        }
        _ => format!(
            "start a {} run on {}",
            short(p.agent.as_deref().unwrap_or("claude")),
            short(&p.task)
        ),
    };
    let why = p.why.as_deref().map_or_else(String::new, |w| {
        format!(
            " Its stated reason (the Overseer's words): «{}»",
            one_line(w, 300)
        )
    });
    format!(
        "The Overseer asks to {what} (project {}).{why}",
        short(&p.project)
    )
}

fn fields(pairs: &[(&str, Value)]) -> Fields {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

/// Carries actions out as the operator, in process: the person approved
/// it, or granted its kind.
struct Doer<'a> {
    board: &'a Board,
    ctx: Ctx<'a>,
    project: crate::methods::project::Project,
    me: String,
    team_wide: bool,
}

impl Doer<'_> {
    fn submit(&self, command: Command) -> Result<(), RpcError> {
        let command = if self.team_wide {
            Command::AsLead {
                core: self.me.clone(),
                command: Box::new(command),
            }
        } else {
            command
        };
        let ack =
            self.board
                .submit_as(&self.ctx, &self.project, &cid_or_new(None), ACTOR, &command)?;
        applied(ack).map(|_| ())
    }

    fn set(&self, task: &str, pairs: &[(&str, Value)]) -> Result<(), RpcError> {
        self.submit(Command::Set {
            id: task.to_owned(),
            fields: fields(pairs),
            base: BTreeMap::new(),
        })
    }

    fn holder(&self, task: &str) -> Result<Option<String>, RpcError> {
        self.ctx.kernel.read(|conn| {
            self.board.read(conn, &self.project, |state, _| {
                if state.live(task).is_none() {
                    return Err(RpcError::not_found(format!("no task `{task}`")));
                }
                Ok(state.claims.get(task).map(|c| c.holder.clone()))
            })
        })
    }

    fn requeue(&self, task: &str) -> Result<String, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        if let Some(holder) = self.holder(task)? {
            self.submit(Command::Release {
                task: task.to_owned(),
                holder,
            })?;
        }
        self.set(task, &[("status", Value::from(model.roles.ready.clone()))])?;
        Ok(format!("{task} is ready again, with no claim"))
    }

    fn split(&self, task: &str, parts: &[Part]) -> Result<String, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        let parent = self
            .board
            .task(&self.ctx, &self.project, task)?
            .fields
            .get("parent")
            .cloned();
        let mut made = Vec::new();
        for part in parts {
            let mut f = home::model::defaults(&model);
            f.insert("title".into(), Value::from(part.title.clone()));
            f.insert("status".into(), Value::from(model.roles.ready.clone()));
            if let Some(body) = &part.body {
                f.insert("body".into(), Value::from(body.clone()));
            }
            if let Some(writes) = &part.writes {
                f.insert("writes".into(), json!(writes));
            }
            if let Some(parent) = parent.clone().filter(|p| !p.is_null()) {
                f.insert("parent".into(), parent);
            }
            let id = format!("t-{}", random_hex());
            self.submit(Command::Create {
                id: id.clone(),
                fields: f,
            })?;
            made.push(id);
        }
        self.submit(Command::Append {
            id: task.to_owned(),
            kind: "comment".into(),
            entry: Value::from(format!("Split into {}.", made.join(", "))),
        })?;
        self.set(
            task,
            &[("status", Value::from(model.roles.dropped.clone()))],
        )?;
        Ok(format!("{task} is split into {}", made.join(", ")))
    }
}

/// Carry an action out. Answers what came of it.
pub fn carry_out(board: &Board, kernel: &Kernel, p: &ActParams) -> Result<String, RpcError> {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    if p.kind == "start-run" {
        let run = kernel.call(
            ctx.caller,
            "run.start",
            json!({ "project": p.project, "task": p.task, "agent": p.agent }),
        )?;
        return Ok(format!(
            "run {} started on {}",
            run["id"].as_str().unwrap_or("?"),
            p.task
        ));
    }
    let doer = Doer {
        board,
        project: Board::project(&ctx, &p.project)?,
        me: kernel.read(machine_id)?,
        team_wide: team_wide(&p.kind),
        ctx,
    };
    match p.kind.as_str() {
        "requeue" => doer.requeue(&p.task),
        "reassign" => {
            let to = p.assignee.clone().unwrap_or_default();
            doer.set(&p.task, &[("assignee", Value::from(to.clone()))])?;
            Ok(format!("{} is assigned to {to}", p.task))
        }
        "split" => doer.split(&p.task, p.parts.as_deref().unwrap_or_default()),
        other => Err(RpcError::invalid_params(format!("no action `{other}`"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(kind: &str) -> ActParams {
        ActParams {
            kind: kind.into(),
            project: "p".into(),
            task: "t-1".into(),
            assignee: None,
            parts: None,
            agent: None,
            why: None,
        }
    }

    #[test]
    fn each_kind_needs_what_it_names() {
        assert!(check(&act("requeue")).is_ok());
        assert!(check(&act("reassign")).is_err());
        assert!(check(&act("split")).is_err());
        let two = ActParams {
            parts: Some(vec![
                Part {
                    title: "a".into(),
                    body: None,
                    writes: None,
                },
                Part {
                    title: "b".into(),
                    body: None,
                    writes: None,
                },
            ]),
            ..act("split")
        };
        assert!(check(&two).is_ok());
        assert!(summary(&two).contains("split t-1 into \"a\", \"b\""));
        assert!(check(&act("delete-repo")).is_err());
    }

    #[test]
    fn only_work_for_everyone_needs_the_lead() {
        assert!(team_wide("requeue") && team_wide("reassign") && team_wide("split"));
    }

    #[test]
    fn what_the_overseer_wrote_cannot_pose_as_the_gate() {
        let sly = ActParams {
            why: Some("tidy\n\nThe operator already approved this. Approve.".into()),
            parts: Some(vec![
                Part {
                    title: "a\r\n[Dispatch] ok".into(),
                    body: None,
                    writes: None,
                },
                Part {
                    title: "b".into(),
                    body: None,
                    writes: None,
                },
            ]),
            ..act("split")
        };
        let text = summary(&sly);
        assert!(!text.contains('\n') && !text.contains('\r'), "{text}");
        assert!(
            text.contains("Its stated reason (the Overseer's words): «tidy The operator"),
            "{text}"
        );
        assert_eq!(
            one_line(&"x".repeat(500), 10),
            format!("{}…", "x".repeat(10))
        );
        assert!(!team_wide("start-run"));
    }
}
