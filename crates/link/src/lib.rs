//! `link`: one person's machines working as one.
//!
//! A project has one home core. Another core linked to it keeps a replica of
//! the home's log (the same commands, replayed through the same rules, so
//! the same board) and an outbox of changes made here that the home has not
//! sequenced yet. What a person sees here is the local view: the replica
//! with the outbox applied on top, rebuilt from scratch every time either
//! moves. This crate is the deciding part of that; the pipes are elsewhere.

use std::collections::BTreeSet;
use std::time::Duration;

use home::{Ack, Board, Command, HomeEvent, HomeRules, Refusal};
use sequence::{Rules, Stamp};
use serde::{Deserialize, Serialize};

/// A change made here and not yet sequenced by the home.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    pub cid: String,
    pub actor: String,
    pub at_ms: i64,
    pub command: Command,
}

/// The board as this machine shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalView {
    pub board: Board,
    /// Tasks whose shown state includes a change the home has not
    /// sequenced yet ("not yet synced").
    pub pending: BTreeSet<String>,
    /// Queued changes the rules already refuse against the home's state;
    /// they will be refused when sent, too.
    pub doomed: Vec<(String, Refusal)>,
    /// What the rules answered each queued change, in order.
    pub answers: Vec<Answer>,
}

/// The rules' answer to a queued change, as this machine shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub cid: String,
    pub ack: Ack,
    /// Whether it changed the board.
    pub changed: bool,
}

impl LocalView {
    /// The answer to the change `cid`, if it is queued.
    pub fn answer(&self, cid: &str) -> Option<&Answer> {
        self.answers.iter().find(|a| a.cid == cid)
    }
}

/// The task a command touches; empty for a command about the whole project.
pub fn task_of(command: &Command) -> &str {
    match command {
        Command::Create { id, .. }
        | Command::Set { id, .. }
        | Command::Append { id, .. }
        | Command::Remove { id }
        | Command::Trash { id }
        | Command::Restore { id }
        | Command::Adopt { id, .. }
        | Command::MovedOut { id, .. } => id,
        Command::Claim { task, .. } | Command::Release { task, .. } => task,
        Command::MoveHome { .. }
        | Command::Doc { .. }
        | Command::Memory { .. }
        | Command::Syncer { .. }
        | Command::Lead { .. }
        | Command::Session { .. }
        | Command::Mail { .. }
        | Command::Clear { .. }
        | Command::Collection { .. }
        | Command::Number {}
        | Command::SetMany { .. }
        | Command::Purge { .. } => "",
        Command::AsLead { command, .. } => task_of(command),
    }
}

/// The home's board with every queued change applied on top, in order.
/// Built fresh from its inputs each time, never patched.
pub fn local_view(home: &Board, home_head: u64, outbox: &[Queued]) -> LocalView {
    let mut board = home.clone();
    let mut head = home_head;
    let mut pending = BTreeSet::new();
    let mut doomed = Vec::new();
    let mut answers = Vec::new();
    for queued in outbox {
        let stamp = Stamp {
            seq: head + 1,
            at_ms: queued.at_ms,
            actor: queued.actor.clone(),
            cid: queued.cid.clone(),
        };
        let outcome = HomeRules::apply(&mut board, &stamp, &queued.command);
        if outcome.changed {
            head = stamp.seq;
            for event in &outcome.events {
                let task = event_task(event);
                if !task.is_empty() {
                    pending.insert(task.to_owned());
                }
            }
        }
        if let Ack::Refused(refusal) = &outcome.ack {
            doomed.push((queued.cid.clone(), refusal.clone()));
        }
        answers.push(Answer {
            cid: queued.cid.clone(),
            ack: outcome.ack,
            changed: outcome.changed,
        });
    }
    LocalView {
        board,
        pending,
        doomed,
        answers,
    }
}

fn event_task(event: &HomeEvent) -> &str {
    match event {
        HomeEvent::Created { id, .. }
        | HomeEvent::Changed { id, .. }
        | HomeEvent::Removed { id, .. }
        | HomeEvent::Appended { id, .. } => id,
        HomeEvent::ClaimGranted { claim, .. } => &claim.task,
        HomeEvent::ClaimReleased { task, .. } => task,
        HomeEvent::HomeMoved { .. }
        | HomeEvent::Doc { .. }
        | HomeEvent::Memory { .. }
        | HomeEvent::SyncerChanged { .. }
        | HomeEvent::LeadChanged { .. }
        | HomeEvent::Session { .. }
        | HomeEvent::Mail { .. }
        | HomeEvent::MailRefused { .. }
        | HomeEvent::Collection { .. } => "",
    }
}

/// How a home answers a core that says where it got to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatchUp {
    /// Send the entries after `after`.
    Entries,
    /// Too far behind (or ahead, or before what the log still holds): send
    /// the whole state instead.
    Snapshot,
}

/// Entries a home sends before it prefers a snapshot.
pub const MAX_CATCH_UP: u64 = 2000;

/// Decide how to bring a core at `after` up to a log that holds entries
/// `oldest..=last`.
pub fn catch_up(after: u64, oldest: u64, last: u64) -> CatchUp {
    if after > last || after + 1 < oldest || last - after > MAX_CATCH_UP {
        CatchUp::Snapshot
    } else {
        CatchUp::Entries
    }
}

/// How long to wait before reconnect attempt `attempt` (0-based): quick at
/// first, then backing off to a ceiling.
pub fn backoff(attempt: u32) -> Duration {
    let ms = 250u64.saturating_mul(1 << attempt.min(5));
    Duration::from_millis(ms.min(5000))
}

/// The note a refused offline change leaves on its task.
pub fn refusal_note(queued: &Queued, refusal: &Refusal) -> String {
    let what = match &refusal {
        Refusal::Stale { stale } => {
            let won: Vec<String> = stale
                .iter()
                .map(|(field, held)| format!("{field} = {} (set by {})", held.value, held.actor))
                .collect();
            format!("someone changed it first: {}", won.join("; "))
        }
        Refusal::UnknownTask { .. } => "the task no longer exists".to_owned(),
        Refusal::Held { holder } => format!("`{}` holds the task", holder.holder),
        // Only an older build refuses this way; overlap is advisory now.
        Refusal::Overlap { holder, paths } => {
            format!(
                "an older core refused it because task {} declares the same paths: {}",
                holder.task,
                paths.join(", ")
            )
        }
        Refusal::NotHolder => "only the holder can release it".to_owned(),
        Refusal::UnknownRecordKind { kind } => format!("`{kind}` is not a record kind"),
        Refusal::NotLead { lead } => match lead {
            Some(l) => format!("core `{}` leads now", l.core),
            None => "no core leads now".to_owned(),
        },
        Refusal::SyncHeld { syncer } => match syncer {
            Some(s) => format!("core `{}` already syncs this project", s.core),
            None => "the syncing core changed first".to_owned(),
        },
        Refusal::BadSession { reason } | Refusal::BadMail { reason } => reason.clone(),
        Refusal::UnknownCollection { kind } => format!("no collection `{kind}`"),
        Refusal::Collection {
            kind, id, reason, ..
        } => format!("{kind} `{id}`: {reason}"),
    };
    format!(
        "An offline change by {} was not applied: {what}.",
        queued.actor
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use home::model::Fields;
    use sequence::Sequencer;
    use serde_json::json;

    use super::*;

    fn f(v: serde_json::Value) -> Fields {
        serde_json::from_value(v).unwrap()
    }

    fn queued(cid: &str, command: Command) -> Queued {
        Queued {
            cid: cid.into(),
            actor: "human:me".into(),
            at_ms: 5,
            command,
        }
    }

    #[test]
    fn a_queued_edit_shows_at_once_and_is_marked_pending() {
        let mut home = Sequencer::<HomeRules>::in_memory().unwrap();
        home.submit(
            "c1",
            "human:me",
            1,
            &Command::Create {
                id: "t-1".into(),
                fields: f(json!({ "title": "A" })),
            },
        )
        .unwrap();
        let outbox = [queued(
            "q1",
            Command::Set {
                id: "t-1".into(),
                fields: f(json!({ "title": "B" })),
                base: BTreeMap::new(),
            },
        )];
        let view = local_view(home.state(), home.head(), &outbox);
        assert_eq!(view.board.tasks["t-1"].fields["title"].value, json!("B"));
        assert_eq!(view.pending, BTreeSet::from(["t-1".to_owned()]));
        assert_eq!(
            home.state().tasks["t-1"].fields["title"].value,
            json!("A"),
            "home untouched"
        );
        let empty = local_view(home.state(), home.head(), &[]);
        assert!(empty.pending.is_empty());
    }

    #[test]
    fn a_queued_edit_the_home_already_beat_is_doomed() {
        let mut home = Sequencer::<HomeRules>::in_memory().unwrap();
        home.submit(
            "c1",
            "a",
            1,
            &Command::Create {
                id: "t-9".into(),
                fields: f(json!({ "status": "ready" })),
            },
        )
        .unwrap();
        home.submit(
            "c2",
            "bob",
            2,
            &Command::Set {
                id: "t-9".into(),
                fields: f(json!({ "status": "landed" })),
                base: BTreeMap::from([("status".to_owned(), 1)]),
            },
        )
        .unwrap();
        let mine = queued(
            "q1",
            Command::Set {
                id: "t-9".into(),
                fields: f(json!({ "status": "review" })),
                base: BTreeMap::from([("status".to_owned(), 1)]),
            },
        );
        let view = local_view(home.state(), home.head(), std::slice::from_ref(&mine));
        assert_eq!(
            view.board.tasks["t-9"].fields["status"].value,
            json!("landed")
        );
        let (cid, refusal) = &view.doomed[0];
        assert_eq!(cid, "q1");
        assert!(refusal_note(&mine, refusal).contains("status = \"landed\" (set by bob)"));
    }

    #[test]
    fn catching_up_prefers_entries_and_falls_back_to_a_snapshot() {
        assert_eq!(catch_up(10, 1, 20), CatchUp::Entries);
        assert_eq!(catch_up(20, 1, 20), CatchUp::Entries);
        assert_eq!(catch_up(0, 1, MAX_CATCH_UP + 1), CatchUp::Snapshot);
        assert_eq!(catch_up(30, 1, 20), CatchUp::Snapshot, "ahead of the home");
        assert_eq!(
            catch_up(3, 10, 20),
            CatchUp::Snapshot,
            "before what the log holds"
        );
    }

    #[test]
    fn backoff_grows_to_a_ceiling() {
        assert_eq!(backoff(0), Duration::from_millis(250));
        assert_eq!(backoff(2), Duration::from_millis(1000));
        assert_eq!(backoff(40), Duration::from_millis(5000));
    }
}
