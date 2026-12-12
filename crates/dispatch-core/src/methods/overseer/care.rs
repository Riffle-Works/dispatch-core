//! Looking after this machine's sessions (step 3): which ones to tell the
//! operator about. A session that stalled, waits on a person, or finished
//! is reported once; a session that stalls again after it recovered is a
//! new report. Values in, values out.
//!
//! A report's text is fixed wording naming the session by its id, which
//! the core makes from safe characters. Nothing a session can set (its
//! label, its status message) goes into it: reports reach the Overseer's
//! agent, and a session must not be able to speak to it through one.

use std::collections::BTreeSet;

/// One session as care sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    pub id: String,
    pub address: String,
    /// The program, such as `claude-code`, when the session says.
    pub client: Option<String>,
    /// The session's state in one word, when it has one.
    pub state: Option<String>,
    /// The gate it waits on, while blocked by one.
    pub waiting_on: Option<String>,
    pub ended_at_ms: Option<i64>,
    /// Whether it holds a task (a claim on a board): only then is its
    /// stalling or ending news in the conversation.
    pub holds_task: bool,
}

/// What to tell the operator about one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// What makes this report the same report again: the session, what
    /// happened, and the gate it waits on.
    pub key: String,
    pub session: String,
    /// `stalled`, `blocked` or `finished`.
    pub state: &'static str,
    pub text: String,
    /// Send the session a nudge: it stalled and is an agent, which reads
    /// its mail.
    pub nudge: bool,
    /// Say it in the conversation. A session that holds no task stalling
    /// or ending is kept (`overseer.reports`, the Sessions page) but not
    /// said: nothing waits on the person for it.
    pub tell: bool,
}

/// This sweep's reports, and the keys to forget because what they
/// reported is no longer so.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub reports: Vec<Report>,
    pub forget: Vec<String>,
}

/// What one session calls for, if anything. Ended sessions count only when
/// they ended after care began (`since_ms`), so a core's first sweep does
/// not report every session that ever ended.
fn report_of(s: &Seen, since_ms: i64) -> Option<Report> {
    let (state, text, nudge) = match s.state.as_deref()? {
        "stalled" => (
            "stalled",
            format!(
                "Session {} has gone quiet: this machine has not heard from it since its \
                 lease ran out.",
                s.id
            ),
            s.client.is_some(),
        ),
        "blocked" => (
            "blocked",
            format!("Session {} is waiting on a person.", s.id),
            false,
        ),
        "done" => (
            "finished",
            format!("Session {} says it is done.", s.id),
            false,
        ),
        "ended" if s.ended_at_ms.is_some_and(|at| at >= since_ms) => {
            ("finished", format!("Session {} ended.", s.id), false)
        }
        _ => return None,
    };
    let gate = s.waiting_on.as_deref().filter(|_| state == "blocked");
    let key = match gate {
        Some(g) => format!("{}:{state}:{g}", s.id),
        None => format!("{}:{state}", s.id),
    };
    Some(Report {
        key,
        session: s.id.clone(),
        state,
        text,
        nudge,
        tell: state == "blocked" || s.holds_task,
    })
}

/// Which sessions to report now, given the keys reported already.
pub fn plan(seen: &[Seen], noticed: &BTreeSet<String>, since_ms: i64) -> Plan {
    let current: Vec<Report> = seen.iter().filter_map(|s| report_of(s, since_ms)).collect();
    let keys: BTreeSet<&str> = current.iter().map(|r| r.key.as_str()).collect();
    Plan {
        forget: noticed
            .iter()
            .filter(|k| !keys.contains(k.as_str()))
            .cloned()
            .collect(),
        reports: current
            .into_iter()
            .filter(|r| !noticed.contains(&r.key))
            .collect(),
    }
}

/// The mail a stalled agent gets.
pub fn nudge_text() -> String {
    "This machine's Overseer has not heard from you for a while. Say where you are \
     (your status, or `session_label`), or ask your person for help."
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: &str, state: &str) -> Seen {
        Seen {
            id: id.into(),
            state: Some(state.into()),
            ..Seen::default()
        }
    }

    #[test]
    fn a_stalled_session_is_reported_once_and_again_only_after_it_recovers() {
        let mut noticed = BTreeSet::new();
        let first = plan(&[seen("t1", "stalled")], &noticed, 0);
        assert_eq!(first.reports.len(), 1);
        assert_eq!(first.reports[0].state, "stalled");
        noticed.insert(first.reports[0].key.clone());
        assert_eq!(
            plan(&[seen("t1", "stalled")], &noticed, 0).reports,
            Vec::new()
        );
        let recovered = plan(&[seen("t1", "working")], &noticed, 0);
        assert_eq!(recovered.forget, vec!["t1:stalled".to_owned()]);
        noticed.clear();
        assert_eq!(plan(&[seen("t1", "stalled")], &noticed, 0).reports.len(), 1);
    }

    #[test]
    fn a_new_gate_is_a_new_report_and_old_endings_are_not_news() {
        let blocked = |gate: &str| Seen {
            waiting_on: Some(gate.into()),
            ..seen("t2", "blocked")
        };
        let mut noticed = BTreeSet::new();
        let one = plan(&[blocked("m-1")], &noticed, 0);
        noticed.insert(one.reports[0].key.clone());
        let two = plan(&[blocked("m-2")], &noticed, 0);
        assert_eq!(two.reports.len(), 1, "another gate is news");
        assert_eq!(two.reports[0].key, "t2:blocked:m-2");

        let old = Seen {
            ended_at_ms: Some(5),
            ..seen("t3", "ended")
        };
        assert_eq!(
            plan(std::slice::from_ref(&old), &BTreeSet::new(), 10).reports,
            Vec::new()
        );
        assert_eq!(
            plan(&[old], &BTreeSet::new(), 1).reports[0].state,
            "finished"
        );
    }

    #[test]
    fn a_session_without_a_task_going_quiet_or_ending_is_kept_but_not_told() {
        let loose = plan(&[seen("t5", "stalled")], &BTreeSet::new(), 0).reports;
        assert!(!loose[0].tell);
        let holding = Seen {
            holds_task: true,
            ended_at_ms: Some(5),
            ..seen("t6", "ended")
        };
        assert!(plan(&[holding], &BTreeSet::new(), 0).reports[0].tell);
        let blocked = plan(&[seen("t7", "blocked")], &BTreeSet::new(), 0).reports;
        assert!(blocked[0].tell, "waiting on a person is always news");
    }

    #[test]
    fn only_a_stalled_agent_is_nudged() {
        let agent = Seen {
            client: Some("claude-code".into()),
            ..seen("a1", "stalled")
        };
        let reports = plan(&[agent, seen("t4", "stalled")], &BTreeSet::new(), 0).reports;
        assert!(reports[0].nudge);
        assert!(!reports[1].nudge, "a plain program reads no mail");
    }
}
