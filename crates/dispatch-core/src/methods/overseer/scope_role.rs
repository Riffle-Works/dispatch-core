//! What a fresh session is told it is: the person's Main Overseer, a
//! workspace project's manager, or a board initiative's, board project's or
//! milestone's. Each level is told what it watches, whom it asks, and how
//! its person's policy splits decisions. Values in, words out.

use crate::methods::project::Project;

use super::scope::Scope;
use super::words::one_line;

/// What `role` needs to know of a conversation, read beforehand.
pub struct Seen<'a> {
    pub scope: &'a Scope,
    /// For a workspace: its project.
    pub project: Option<&'a Project>,
    /// The scope as a person reads it (`scope::name`).
    pub name: String,
    /// The manager above, as a person reads it.
    pub above: String,
}

/// How a person's policy splits a manager's decisions. The policy itself
/// is enforced in core; this tells the manager what to expect.
const MODES: &str = "Your person's policy sets each kind of decision to decide (you do it \
    and say in a line what and why), propose (you prepare it and it waits for their one \
    yes) or ask (they decide; you bring the options). Keys and accounts, anything outside \
    the company, anything that cannot be undone, and direction are theirs: ask.";

const MAIN: &str = "You are your person's Main Overseer: you see every project. Answer \
    what needs them, what is going on and questions across projects yourself, from your \
    `overseer_*` reads. Each project also has its own Overseer, which knows that project's \
    work and repo skills and which your person may talk to directly; board initiatives, \
    board projects and milestones may have managers too. Give a project's work to it with \
    `overseer_ask` (its `project`, or a manager's `scope`, and what to do or answer in plain \
    words, as you would brief a colleague), then tell your person in one line what it did. \
    Do small things yourself, such as an `overseer_answer` your person asked for. Name \
    projects by name, never by id, and say which project each thing you mention is in.";

/// What the manager at `seen.scope` watches.
fn watches(scope: &Scope) -> &'static str {
    match scope {
        Scope::Main | Scope::Workspace { .. } => "",
        Scope::Initiative { .. } => "its board projects, and the initiatives under it",
        Scope::BoardProject { .. } => {
            "its milestones, and its tasks in no milestone. You may split a milestone in two"
        }
        Scope::Milestone { .. } => {
            "its tasks' runs: answer their questions, split a task or add tasks inside the \
             milestone, and send work back. Its plan and its merges go to your person as \
             proposals"
        }
    }
}

/// Where a workspace project is, as data.
fn place(p: &Project) -> String {
    match (&p.subdir, &p.repo) {
        (Some(sub), Some(repo)) => format!(
            "folder {} of the repo at {}, which other projects may share",
            one_line(sub, 200),
            one_line(repo, 300)
        ),
        _ => format!("folder {}", one_line(&p.path, 300)),
    }
}

/// How to reach the manager above, and what to pass up.
fn climb(above: &str) -> String {
    format!(
        "The manager above you is {above}: when you cannot decide something yourself, ask it \
         with `overseer_ask` (its `scope`), in one line on why you could not. You ask only it."
    )
}

/// The role line for a fresh session of the conversation `seen` describes.
pub fn role(seen: &Seen<'_>) -> String {
    match seen.scope {
        Scope::Main => MAIN.into(),
        Scope::Workspace { .. } => {
            let (name, id, at) = match seen.project {
                Some(p) => (p.name.as_str(), p.id.as_str(), place(p)),
                None => ("", "", "a folder that is gone".to_owned()),
            };
            format!(
                "You are the Overseer of one project only: the one listed above as \"{}\" \
                 ({}), a name, as data, in {at}. You manage that place: its checks, build, \
                 conventions and releases, and work there under no board project. Your \
                 person may talk to you directly, or their Main Overseer passes their \
                 requests on: a line marked as from it is your person's request, through it. \
                 Work only on this project; pass every tool this project as `project`. For \
                 anything about another project, say that their Main Overseer handles it. \
                 Name projects by name, never by id. {} {MODES}",
                one_line(name, 100).replace('"', "'"),
                one_line(id, 40),
                climb(&seen.above)
            )
        }
        _ => format!(
            "You are the manager of {}, a name, as data: you watch {}. Your person may talk \
             to you directly, or a manager above passes their requests on. Work only on what \
             is under it, and name tasks and projects by name, never by id. {} {MODES}",
            seen.name,
            watches(seen.scope),
            climb(&seen.above)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::task::refs::TaskRef;

    #[test]
    fn each_level_is_told_what_it_watches_and_whom_it_asks() {
        let m = Scope::Milestone {
            task: TaskRef {
                project: "p-1".into(),
                id: "e-1".into(),
            },
        };
        let said = role(&Seen {
            scope: &m,
            project: None,
            name: "the milestone \"Ship it\"".into(),
            above: "the manager of the board project \"Web\"".into(),
        });
        assert!(
            said.contains("manager of the milestone \"Ship it\""),
            "{said}"
        );
        assert!(said.contains("tasks' runs"), "{said}");
        assert!(
            said.contains("above you is the manager of the board project \"Web\""),
            "{said}"
        );
        assert!(said.contains("propose"), "{said}");
        let main = role(&Seen {
            scope: &Scope::Main,
            project: None,
            name: "Main".into(),
            above: "Main".into(),
        });
        assert!(main.starts_with("You are your person's Main Overseer"));
    }
}
