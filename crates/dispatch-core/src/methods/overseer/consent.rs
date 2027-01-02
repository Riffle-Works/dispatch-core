//! When the person asked: who consented to what the Overseer does.
//!
//! - **The operator calling** (`overseer.act`, `overseer.answer` and the
//!   create and dispatch methods, from the CLI or the app) is a person
//!   deciding: taken at once.
//! - **The Overseer, in a turn that answers its person's own words**: also
//!   taken at once. The core marks a turn *asked* when the lines it hands
//!   the agent include a `user` line, which only `overseer.say` writes and
//!   only the operator may call. The agent cannot set it or claim it: the
//!   flag lives in the conversation's host-only spec, set by the core when
//!   it prepares the turn. One asked turn covers at most [`ASKED_LIMIT`]
//!   actions and answers; past that they ask as below.
//! - **The Overseer on its own initiative** (a turn it started to flag
//!   something down, which carries no `user` line): goes by the policy
//!   (`policy.rs`): taken and recorded when the kind is `decide`, else it
//!   asks through a gate (a proposal for `propose`), unless the person
//!   granted every kind the action needs.
//! - **An `ask`** always goes through a gate, whoever asks and whatever
//!   was granted or said.
//!
//! Editing a task, messaging a run and sending as the person follow the
//! same three rules; what speaks for the person is labelled as the
//! Overseer's to everyone it reaches, and the consent rides in its data.
//!
//! Answering for the person (`overseer.answer`) needs the person's word:
//! the operator, or an asked turn. A grant never covers it, and the
//! Overseer never answers a gate it raised itself.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use kernel::rpc::RpcError;

use super::store::{self, Line};

/// The most actions and answers one asked turn takes without a gate.
pub const ASKED_LIMIT: u32 = 10;

/// A turn answering the person's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    /// The latest line of theirs this turn answers.
    pub line: u64,
    /// Actions and answers taken on it so far.
    pub used: u32,
}

/// Whether a turn handing the agent `pending` answers its person: the
/// latest `user` line among them, or an `ask` Main put on its person's
/// own words. Such an ask goes on from what Main had already used of that
/// line's actions, so one line of the person's never covers more than
/// [`ASKED_LIMIT`] actions on each side.
pub fn asked_by(pending: &[Line]) -> Option<Asked> {
    pending
        .iter()
        .filter_map(|l| match (&*l.role, &l.refs) {
            ("user", _) => Some(Asked { line: l.n, used: 0 }),
            ("ask", Some(r)) if r.consent => Some(Asked {
                line: l.n,
                used: r.spent.unwrap_or(ASKED_LIMIT),
            }),
            _ => None,
        })
        .max_by_key(|a| a.line)
}

/// Set what `spec`'s next turn, handing the agent `pending`, is asked. A
/// line given again because its turn failed goes on from what it had used,
/// whatever turns came between.
pub fn next_turn(spec: &mut store::Spec, pending: &[Line]) {
    spec.last_asked = spec.asked.or(spec.last_asked);
    spec.asked = asked_by(pending).map(|mut a| {
        if let Some(b) = spec.last_asked.filter(|b| b.line == a.line) {
            a.used = a.used.max(b.used);
        }
        a
    });
}

/// Take one of an asked turn's actions: the person's line, while any are
/// left.
pub fn take(asked: &mut Option<Asked>) -> Option<u64> {
    let a = asked.as_mut()?;
    if a.used >= ASKED_LIMIT {
        return None;
    }
    a.used += 1;
    Some(a.line)
}

/// How an action was allowed, as `Action.consent` records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    /// The operator called.
    Operator,
    /// The Overseer, on the person's word in this line.
    Asked(u64),
    /// A grant in force.
    Granted,
    /// A person answered its gate. From `consent_now`: it waits on one, an
    /// `ask` its person decides.
    Gate,
    /// The policy lets the manager decide it: taken, and recorded.
    Decided,
    /// From `consent_now` only: it waits on its person's yes, a proposal.
    Proposed,
}

impl Consent {
    pub fn word(self) -> String {
        match self {
            Consent::Operator => "operator".into(),
            Consent::Asked(n) => format!("asked in line {n}"),
            Consent::Granted => "grant".into(),
            Consent::Gate => "gate".into(),
            Consent::Decided => "decided".into(),
            Consent::Proposed => "proposal".into(),
        }
    }

    /// Whether it waits on its person rather than going ahead now.
    pub fn waits(self) -> bool {
        matches!(self, Consent::Gate | Consent::Proposed)
    }
}

/// Take one asked action for `conversation`'s running turn, inside a
/// write: the person's line, or `None` when the turn was not asked or has
/// used its share.
pub fn use_asked(conn: &Connection, conversation: &str) -> Result<Option<u64>, RpcError> {
    let mut spec = store::spec(conn, conversation)?;
    let line = take(&mut spec.asked);
    let Some(n) = line else { return Ok(None) };
    // An ask from Main draws on Main's budget for its person's line too, so
    // the two sides share it rather than each spending a copy.
    if let Some((main, on)) = source(conn, conversation, n)? {
        let mut theirs = store::spec(conn, &main)?;
        let same = theirs.asked.is_some_and(|a| a.line == on);
        if !same || take(&mut theirs.asked).is_none() {
            return Ok(None);
        }
        store::save_spec(conn, &main, &theirs)?;
    }
    store::save_spec(conn, conversation, &spec)?;
    Ok(line)
}

/// What a running turn has of its person's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Words {
    /// It answers nothing they said.
    None,
    /// They spoke, and the turn has used all one line covers.
    Spent,
    /// They spoke, and it covers more.
    Left,
}

/// What `conversation`'s running turn has of its person's words, taking
/// none: [`use_asked`] gives a line exactly when this is [`Words::Left`].
pub fn words(conn: &Connection, conversation: &str) -> Result<Words, RpcError> {
    let Some(asked) = store::spec(conn, conversation)?.asked else {
        return Ok(Words::None);
    };
    let left = asked.used < ASKED_LIMIT
        && match source(conn, conversation, asked.line)? {
            Some((main, on)) => store::spec(conn, &main)?
                .asked
                .is_some_and(|a| a.line == on && a.used < ASKED_LIMIT),
            None => true,
        };
    Ok(if left { Words::Left } else { Words::Spent })
}

/// For an asked turn on Main's `ask` (line `n` of `conversation`): Main's
/// conversation and the person's line there it carries consent from.
fn source(
    conn: &Connection,
    conversation: &str,
    n: u64,
) -> Result<Option<(String, u64)>, RpcError> {
    let lines = store::lines(conn, conversation)?;
    Ok(lines
        .into_iter()
        .find(|l| l.n == n && l.role == "ask")
        .and_then(|l| l.refs)
        .filter(|r| r.consent)
        .and_then(|r| Some((r.conversation?, r.on?))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: u64, role: &str) -> Line {
        Line {
            n,
            role: role.into(),
            text: String::new(),
            delivered: false,
            at_ms: 0,
            refs: None,
            dismissed: false,
            attachments: Vec::new(),
            replies: Vec::new(),
        }
    }

    #[test]
    fn a_line_given_again_never_covers_more_than_one_lines_actions() {
        let mut spec = store::Spec::default();
        let said = [line(4, "user")];
        next_turn(&mut spec, &said);
        for _ in 0..9 {
            assert_eq!(take(&mut spec.asked), Some(4));
        }
        next_turn(&mut spec, &said);
        assert_eq!(spec.asked.unwrap().used, 9, "its turn failed");
        next_turn(&mut spec, &[line(5, "report")]);
        assert_eq!(spec.asked, None, "a turn of Dispatch's own");
        next_turn(&mut spec, &[line(4, "user"), line(6, "report")]);
        assert_eq!(take(&mut spec.asked), Some(4));
        assert_eq!(take(&mut spec.asked), None, "ten in all");
        next_turn(&mut spec, &[line(7, "user")]);
        assert_eq!(spec.asked.unwrap().used, 0, "they spoke again");
    }

    #[test]
    fn only_the_persons_own_line_makes_a_turn_asked() {
        assert_eq!(asked_by(&[line(1, "report"), line(2, "notice")]), None);
        assert_eq!(
            asked_by(&[line(3, "user"), line(4, "report"), line(5, "user")]),
            Some(Asked { line: 5, used: 0 })
        );
        for role in ["assistant", "tool", "system", "error"] {
            assert_eq!(asked_by(&[line(1, role)]), None, "{role}");
        }
    }

    #[test]
    fn mains_ask_carries_only_what_is_left_of_its_persons_line() {
        let ask = |consent: bool, spent: Option<u32>| Line {
            refs: Some(super::super::store::LineRefs {
                kind: "ask".into(),
                consent,
                spent,
                ..Default::default()
            }),
            ..line(4, "ask")
        };
        assert_eq!(
            asked_by(&[ask(false, None)]),
            None,
            "Main on its own asks first"
        );
        let mut asked = asked_by(&[ask(true, Some(8))]);
        assert_eq!(asked, Some(Asked { line: 4, used: 8 }));
        assert!(take(&mut asked).is_some() && take(&mut asked).is_some());
        assert_eq!(take(&mut asked), None, "the person's line is used up");
        assert_eq!(
            asked_by(&[ask(true, None)]).map(|a| a.used),
            Some(ASKED_LIMIT)
        );
    }

    #[test]
    fn main_and_its_project_spend_one_budget_for_a_persons_line() {
        use super::super::store::{LineRefs, Spec};
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE overseer_conversations (id TEXT, spec TEXT);
             CREATE TABLE overseer_lines (conversation TEXT, n INTEGER, role TEXT, text TEXT,
               delivered INTEGER, at_ms INTEGER, refs TEXT, dismissed INTEGER, files TEXT, replies TEXT);",
        )
        .unwrap();
        // Main answers line 4 of its person's and has used 8 of it, this ask included.
        let spec = |asked| {
            serde_json::to_string(&Spec {
                asked,
                ..Spec::default()
            })
            .unwrap()
        };
        let refs = LineRefs {
            kind: "ask".into(),
            conversation: Some("main".into()),
            consent: true,
            spent: Some(8),
            on: Some(4),
            ..LineRefs::default()
        };
        conn.execute(
            "INSERT INTO overseer_conversations VALUES ('main', ?1), ('proj', ?2)",
            (
                spec(Some(Asked { line: 4, used: 8 })),
                spec(Some(Asked { line: 2, used: 8 })),
            ),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO overseer_lines VALUES ('proj', 2, 'ask', 'rebase', 0, 0, ?1, 0, NULL, NULL)",
            [serde_json::to_string(&refs).unwrap()],
        )
        .unwrap();
        assert_eq!(words(&conn, "proj").unwrap(), Words::Left);
        // Main spends one more; the project gets only the one left.
        assert_eq!(use_asked(&conn, "main").unwrap(), Some(4));
        assert_eq!(use_asked(&conn, "proj").unwrap(), Some(2));
        assert_eq!(
            use_asked(&conn, "proj").unwrap(),
            None,
            "both sides used the line up"
        );
        assert_eq!(use_asked(&conn, "main").unwrap(), None);
        assert_eq!(words(&conn, "proj").unwrap(), Words::Spent);
    }
}
