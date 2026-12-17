//! What waits on the person when an agent ran out of usage (a failed run,
//! or the Overseer itself), or a run the core could not resume after it
//! restarted. Fixed words, as every flag's are; when its
//! usage resets is the core's own reading of the time, never the agent's
//! words.

use super::flag::{RunRef, Waiting, Who, blank, of_run, with_run};

/// ` (resets 4:00 PM)`, or nothing when no time is known.
fn resets(words: Option<&str>) -> String {
    words.map(|w| format!(" (resets {w})")).unwrap_or_default()
}

/// A run whose agent ran out of usage: try it again where it stopped, or
/// leave it stopped.
pub fn run(run: &RunRef, resets_at: Option<&str>, at_ms: i64) -> Waiting {
    Waiting {
        todo: format!(
            "{} stopped: its agent ran out of usage{}. Answer: retry, or stop.",
            of_run(run),
            resets(resets_at)
        ),
        choices: vec!["retry".into(), "stop".into()],
        method: "run.retry".into(),
        ..with_run(blank(&run.id, "usage-limit", at_ms), Who::Run(run))
    }
}

/// A run the core could not resume after it restarted: Resume it where it
/// was, or stop it.
pub fn interrupted(run: &RunRef, at_ms: i64) -> Waiting {
    Waiting {
        todo: format!(
            "{} was interrupted: Dispatch restarted and could not resume its agent. \
             Answer: resume, or stop.",
            of_run(run)
        ),
        choices: vec!["resume".into(), "stop".into()],
        method: "run.retry".into(),
        ..with_run(blank(&run.id, "interrupted", at_ms), Who::Run(run))
    }
}

/// The Overseer's own conversation, out of usage. Never reported to the
/// Overseer: it is the one that cannot answer.
pub fn overseer(conversation: &str, resets_at: Option<&str>, at_ms: i64) -> Waiting {
    Waiting {
        todo: format!(
            "The Overseer ran out of usage{}. Answer: retry, or stop.",
            resets(resets_at)
        ),
        choices: vec!["retry".into(), "stop".into()],
        method: "overseer.retry".into(),
        ..with_run(blank(conversation, "usage-limit", at_ms), Who::Overseer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app3() -> RunRef {
        RunRef {
            id: "r-1".into(),
            project: "p-1".into(),
            task: "t-1".into(),
            key: Some("APP-3".into()),
            project_name: Some("dispatch-app".into()),
        }
    }

    #[test]
    fn an_interrupted_run_waits_with_resume() {
        let w = interrupted(&app3(), 5);
        assert_eq!(w.kind, "interrupted");
        assert_eq!(
            w.todo,
            "The run on APP-3 (project dispatch-app) was interrupted: Dispatch restarted and \
             could not resume its agent. Answer: resume, or stop."
        );
        assert_eq!(w.choices, ["resume", "stop"]);
        assert_eq!(w.method, "run.retry");
        assert_eq!(w.run.as_deref(), Some("r-1"));
    }

    #[test]
    fn a_run_out_of_usage_waits_with_try_again_and_when_it_resets() {
        let w = run(&app3(), Some("4:00 PM"), 5);
        assert_eq!(w.kind, "usage-limit");
        assert_eq!(
            w.todo,
            "The run on APP-3 (project dispatch-app) stopped: its agent ran out of usage \
             (resets 4:00 PM). Answer: retry, or stop."
        );
        assert_eq!(w.choices, ["retry", "stop"]);
        assert_eq!(w.method, "run.retry");
        assert_eq!(w.run.as_deref(), Some("r-1"));
        assert!(w.announce);
        let unknown = run(&app3(), None, 5);
        assert!(
            unknown.todo.contains("ran out of usage. Answer"),
            "{}",
            unknown.todo
        );
    }

    #[test]
    fn the_overseer_out_of_usage_is_listed_but_never_reported_to_it() {
        let w = overseer("o-1", Some("Mon 21 Dec, 9:00 AM"), 5);
        assert_eq!(w.item, "o-1");
        assert_eq!(w.method, "overseer.retry");
        assert!(
            w.todo
                .starts_with("The Overseer ran out of usage (resets Mon 21 Dec")
        );
        assert!(!w.announce);
    }
}
