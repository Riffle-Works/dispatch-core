//! The Overseer's actions (step 5): requeue, reassign, split a task; and
//! creating and dispatching work (`make`). What each needs and says is
//! decided here from values; carrying one out goes through the project's
//! line, where a team-wide action arrives wrapped as `AsLead` so the rules
//! refuse it from a core that does not lead.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::edit::{self, TaskEdit};
use super::make::{self, DispatchSpec, NewPlan, NewTask};
use super::speak;
use super::words::{one_line, plain};

/// The longest `why` a run is sent back with.
const SEND_BACK_WHY: usize = 4_000;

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
    /// `split`, `dispatch` (start a run; `start-run` is its old name),
    /// `dispatch-milestone` (start runs on a milestone's tasks, wave by
    /// wave), `create-task`, `create-plan`, `edit-task`, `message-run`,
    /// `send-as-person`, `send-back` (resume a run's agent to fix what
    /// `why` says), `clean-worktrees` (clean the worktrees `paths` names),
    /// `move-run` (a run to machine `on`, or here `from` one),
    /// `add-project` (register `folder` as a project; `project` is empty),
    /// `merge` (a run), `land` (a milestone) or `set-policy` (`policy`).
    pub kind: String,
    /// The project: its id or name.
    pub project: String,
    /// The task it acts on; none for `create-task`, `create-plan`,
    /// `message-run` and `send-as-person`.
    #[serde(default)]
    pub task: String,
    /// For `reassign`: who the task goes to.
    pub assignee: Option<String>,
    /// For `split`: the tasks it becomes, two or more.
    pub parts: Option<Vec<Part>>,
    /// For `dispatch`: the agent (`claude` by default).
    pub agent: Option<String>,
    /// For `dispatch`: the model, for agents that take one.
    pub model: Option<String>,
    /// For `dispatch`: notes for the run, added to its opening prompt as the
    /// Overseer's; the task's description comes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// For `create-task`: the task.
    pub new_task: Option<NewTask>,
    /// For `create-plan`: the milestone and its tasks.
    pub plan: Option<NewPlan>,
    /// For `create-task` and `create-plan`: start runs on what is made.
    pub dispatch: Option<DispatchSpec>,
    /// For `edit-task`: the fields it changes and the revs it read.
    pub edit: Option<TaskEdit>,
    /// For `message-run` and `send-back`: the run whose agent it reaches.
    pub run: Option<String>,
    /// For `send-as-person`: who it reaches, as `message.send` addresses
    /// them (`human:<handle>`, `channel:<name>`, `agent:<operator>/<name>`).
    pub to: Option<Vec<String>>,
    /// For `message-run` and `send-as-person`: the message.
    pub body: Option<String>,
    /// Why, for the person deciding; for `send-back`, what to fix, which
    /// its agent is given.
    pub why: Option<String>,
    /// For `clean-worktrees`: the worktree folders to clean, as a
    /// `worktrees.clean` dry run listed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// For `add-project`: its folder, as an absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// For `add-project`: what to call it; its folder's name when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// For `watch`: the watch to start, as `watch.start` made it. Its
    /// person sees the whole command before it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<crate::methods::watch::Spec>,
    /// For `send-back`: also pass on every finding of the run's last
    /// security pass, so `why` may be left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<bool>,
    /// For `dispatch`: start it on this cloud machine of the person's
    /// (`machine_status` names those up) instead of here. For `move-run`:
    /// the machine the run goes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// For `move-run`: the machine to bring the run here from, in place of
    /// `on`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// For `dispatch-milestone`: the milestone whose tasks it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// For `dispatch-milestone`: its title and tasks, read by the core for
    /// the person deciding; never the Overseer's to give.
    #[serde(skip)]
    #[schemars(skip)]
    pub counted: Option<super::milestone_act::Counted>,
    /// For `dispatch-milestone`: the open tasks its person is asked about,
    /// as they stood. Always read by the core when asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub bound: Option<Vec<super::milestone_act::Bound>>,
    /// For `set-policy`: the change to the person's policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<super::policy_api::Change>,
    /// For `merge` and `land`: the commit and checks its person is shown,
    /// which their yes binds to. Always read by the core when asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub shown: Option<super::policy_bind::Shown>,
    /// For `set-policy`: the mode it replaces, and where that came from.
    /// Always read by the core when asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub policy_was: Option<String>,
}

impl ActParams {
    /// An action of `kind` on `project`, with nothing else set yet.
    pub fn of(kind: &str, project: &str) -> ActParams {
        ActParams {
            kind: kind.into(),
            project: project.into(),
            task: String::new(),
            assignee: None,
            parts: None,
            agent: None,
            model: None,
            context: None,
            new_task: None,
            plan: None,
            dispatch: None,
            edit: None,
            run: None,
            to: None,
            body: None,
            why: None,
            paths: None,
            folder: None,
            name: None,
            watch: None,
            security: None,
            on: None,
            from: None,
            milestone: None,
            counted: None,
            bound: None,
            policy: None,
            shown: None,
            policy_was: None,
        }
    }
}

/// What came of an action: in words, and the tasks and runs it made.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub tasks: Vec<String>,
    pub runs: Vec<String>,
}

impl Outcome {
    pub fn said(text: String) -> Outcome {
        Outcome {
            text,
            ..Outcome::default()
        }
    }
}

/// An action's kind by its one name: `start-run` is `dispatch`.
pub fn canonical(kind: &str) -> &str {
    if kind == "start-run" {
        "dispatch"
    } else {
        kind
    }
}

/// Whether an action acts for everyone on the project, so only the lead's
/// Overseer may take it. Starting a run here is this machine's own work.
pub fn team_wide(kind: &str) -> bool {
    matches!(kind, "requeue" | "reassign" | "split")
}

/// Refuse an action missing what its kind needs, or naming its targets in
/// a way the person deciding would not see as written.
pub fn check(p: &ActParams) -> Result<(), String> {
    if make::is_make(canonical(&p.kind)) {
        return make::check(p);
    }
    if speak::is_speak(&p.kind) {
        return speak::check(p);
    }
    if p.kind == "edit-task" {
        return edit::check(p);
    }
    if p.kind == "clean-worktrees" {
        return clean_paths(p);
    }
    if p.kind == super::add_api::KIND {
        return super::add_api::check(p);
    }
    if super::policy_act::covers(&p.kind) {
        return super::policy_act::check(p);
    }
    if p.kind == super::milestone_act::KIND {
        return super::milestone_act::check(p);
    }
    if p.kind == super::move_act::KIND {
        return super::move_act::check(p);
    }
    if p.kind == "watch" {
        return watch_check(p);
    }
    if p.kind == "send-back" {
        let run = p.run.as_deref().ok_or("`send-back` needs `run`")?;
        plain("run", run)?;
        return match (p.why.as_deref(), p.security) {
            (Some(why), _) => super::words::text("why", why, SEND_BACK_WHY),
            (None, Some(true)) => Ok(()),
            (None, _) => Err(
                "`send-back` needs `why`: what to fix, or `security` to pass on the \
                     security review's findings"
                    .into(),
            ),
        };
    }
    plain("task", &p.task)?;
    for (what, value) in [("assignee", &p.assignee), ("agent", &p.agent)] {
        if let Some(v) = value {
            plain(what, v)?;
        }
    }
    match p.kind.as_str() {
        "requeue" => Ok(()),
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

/// `watch` carries a watch whose numbers hold, running in an absolute folder.
fn watch_check(p: &ActParams) -> Result<(), String> {
    let w = p.watch.as_ref().ok_or("`watch` needs `watch`")?;
    crate::methods::watch::rules::check(&crate::methods::watch::rules::Given {
        title: &w.title,
        command: w.command.as_deref(),
        on_run: w.on.is_some(),
        strict: true,
        every_secs: Some(w.every_secs),
        until: None,
        expires_in_mins: Some(w.expires_in_mins),
    })?;
    plain("watch id", &w.id)?;
    plain("for", &w.target)?;
    match &w.cwd {
        Some(cwd) if cwd.starts_with('/') && !cwd.contains(['\n', '\r']) => Ok(()),
        _ => Err("a watch runs in an absolute folder (`cwd`)".into()),
    }
}

/// The watch in words: the whole command, where, how often and for how long.
fn watch_words(p: &ActParams) -> String {
    let Some(w) = &p.watch else {
        return "start a watch".into();
    };
    let told = if w.target == "overseer" {
        "tell you".to_owned()
    } else {
        format!("tell run {}", one_line(&w.target, 80))
    };
    let what = match (&w.command, &w.on) {
        (Some(_), _) => "run the command below".to_owned(),
        (None, Some(on)) => format!("follow run {}", one_line(&on.run, 80)),
        (None, None) => "watch".into(),
    };
    format!(
        "start a watch, \"{}\": {what} in {} every {}s {}, for up to {} minutes, and {told} \
         when it fires",
        one_line(&w.title, 120),
        one_line(w.cwd.as_deref().unwrap_or("?"), 300),
        w.every_secs,
        w.until.words(),
        w.expires_in_mins
    )
}

/// `clean-worktrees` names one or more absolute folders, each on one line.
fn clean_paths(p: &ActParams) -> Result<(), String> {
    let paths = p.paths.as_deref().unwrap_or_default();
    if paths.is_empty() {
        return Err("`clean-worktrees` needs `paths`: the worktrees a dry run listed".into());
    }
    for path in paths {
        if !path.starts_with('/') || path.contains(['\n', '\r']) || path.len() > 4096 {
            return Err(format!(
                "`paths` holds absolute folders, not `{}`",
                one_line(path, 80)
            ));
        }
    }
    Ok(())
}

/// The action in one line, for the person deciding it. Everything the
/// Overseer wrote is flattened; the full action rides in the gate's data.
pub fn summary(p: &ActParams) -> String {
    let short = |s: &str| one_line(s, 80);
    let what = summary_what(p);
    let why = p.why.as_deref().map_or_else(String::new, |w| {
        format!(
            " Its stated reason (the Overseer's words): «{}»",
            one_line(w, 300)
        )
    });
    // A watch's command closes the text, whole and verbatim.
    let command = match p.watch.as_ref().and_then(|w| w.command.as_deref()) {
        Some(c) if canonical(&p.kind) == "watch" => {
            format!("\n\n{}", crate::methods::watch::rules::command_block(c))
        }
        _ => String::new(),
    };
    let project = if p.project.is_empty() {
        String::new()
    } else {
        format!(" (project {})", short(&p.project))
    };
    format!("The Overseer asks to {what}{project}.{why}{command}")
}

/// What an action does, in words: the heart of its summary.
pub fn summary_what(p: &ActParams) -> String {
    let short = |s: &str| one_line(s, 80);
    match canonical(&p.kind) {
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
        "edit-task" => edit::what(p),
        super::milestone_act::KIND => super::milestone_act::what(p),
        super::move_act::KIND => super::move_act::what(p),
        "watch" => watch_words(p),
        "message-run" | "send-as-person" => speak::what(p),
        "send-back" if p.security == Some(true) => format!(
            "send run {} back to its agent to fix what its security review found",
            short(p.run.as_deref().unwrap_or("?"))
        ),
        "send-back" => format!(
            "send run {} back to its agent to fix what it says",
            short(p.run.as_deref().unwrap_or("?"))
        ),
        "clean-worktrees" => {
            let paths = p.paths.as_deref().unwrap_or_default();
            let shown: Vec<String> = paths.iter().take(5).map(|s| short(s)).collect();
            let more = paths.len().saturating_sub(shown.len());
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!(
                "clean up {} worktrees (remove them, or delete their build output): {}{more}",
                paths.len(),
                shown.join(", ")
            )
        }
        super::add_api::KIND => super::add_api::what(p),
        k if super::policy_act::covers(k) => super::policy_act::what(p),
        _ => make::what(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(kind: &str) -> ActParams {
        ActParams {
            task: "t-1".into(),
            ..ActParams::of(kind, "p")
        }
    }

    #[test]
    fn a_watch_gate_shows_its_command_whole_and_refuses_hidden_characters() {
        use crate::methods::watch::{Spec, Until, rules::MAX_COMMAND};
        let command = format!("true\n{}", "y".repeat(MAX_COMMAND - 5));
        let mut w = Spec {
            id: "w-1".into(),
            title: "CI".into(),
            command: Some(command.clone()),
            on: None,
            every_secs: 30,
            until: Until::ExitZero,
            expires_in_mins: 60.0,
            target: "overseer".into(),
            project: Some("p".into()),
            cwd: Some("/p".into()),
        };
        let mut p = ActParams {
            watch: Some(w.clone()),
            ..ActParams::of("watch", "p")
        };
        let said = summary(&p);
        let shown = command.replacen('\n', "⏎\n", 1);
        assert!(said.ends_with(&format!("```\n{shown}\n```")), "{said}");
        assert!(check(&p).is_ok());
        w.command = Some("echo ok \u{202E}".into());
        p.watch = Some(w);
        assert!(check(&p).unwrap_err().contains("bidi"));
    }

    #[test]
    fn a_worktree_clean_names_absolute_folders() {
        let clean = |paths: &[&str]| ActParams {
            paths: Some(paths.iter().map(|s| (*s).to_owned()).collect()),
            ..ActParams::of("clean-worktrees", "p")
        };
        assert!(check(&clean(&["/w/a", "/w/b"])).is_ok());
        assert!(check(&clean(&[])).is_err());
        assert!(check(&clean(&["relative"])).is_err());
        assert!(summary(&clean(&["/w/a"])).contains("clean up 1 worktrees"));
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
        assert!(!team_wide("start-run") && !team_wide("dispatch"));
        assert_eq!(canonical("start-run"), "dispatch");
        assert!(check(&act("start-run")).is_ok(), "the old name still works");
    }
}
