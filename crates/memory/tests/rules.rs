//! Memory's rules, from the old daemon's `engine-proposals.test.ts`: a
//! proposal is not memory until a person approves it.

use memory::model::{Kind, Reason, Scope, Status, Trust};
use memory::rules::{Outcome, ProposalState, REJECTION_HOLD_MS};
use memory::{Ack, NewEntry, Op, Shelf};
use sequence::Stamp;

const PERSON: &str = "human:wyat";
const RUN: &str = "run:r-1";

struct Mem {
    shelf: Shelf,
    n: i64,
    at: i64,
}

impl Mem {
    fn new() -> Mem {
        Mem {
            shelf: Shelf::default(),
            n: 0,
            at: 1_000,
        }
    }

    fn run(&mut self, actor: &str, op: &Op) -> Ack {
        self.n += 1;
        self.at += 1_000;
        let stamp = Stamp {
            seq: 1,
            at_ms: self.at,
            actor: actor.into(),
            cid: format!("c{}", self.n),
        };
        let before = self.shelf.clone();
        let (ack, events) = memory::apply(&mut self.shelf, &stamp, op);
        if events.is_empty() {
            assert_eq!(before, self.shelf);
        }
        ack
    }

    fn done(&mut self, actor: &str, op: &Op) -> (Outcome, Option<String>, Option<String>) {
        match self.run(actor, op) {
            Ack::Done {
                outcome,
                entry,
                proposal,
            } => (outcome, entry, proposal),
            Ack::Refused { message, .. } => panic!("refused: {message}"),
        }
    }
}

fn lesson(scope: Scope, title: &str) -> Op {
    Op::Save(NewEntry {
        scope,
        kind: Kind::Hazard,
        title: title.into(),
        body: "details".into(),
        milestone: None,
        applies_to: vec![],
        project: None,
        pinned: false,
        supersedes: None,
        origin: None,
    })
}

fn decide(proposal: &str, approve: bool) -> Op {
    Op::Decide {
        proposal: proposal.into(),
        approve,
        reason: None,
    }
}

#[test]
fn a_proposal_is_not_memory_until_a_person_approves_it() {
    let mut m = Mem::new();
    let (outcome, entry, proposal) = m.done(RUN, &lesson(Scope::Team, "pnpm ignores onlyBuilt"));
    assert_eq!((outcome, entry), (Outcome::Proposed, None));
    assert!(m.shelf.entries.is_empty(), "nothing is memory yet");
    let p = proposal.unwrap();
    let agent = m.run("agent:x", &decide(&p, true));
    assert!(matches!(agent, Ack::Refused { ref why, .. } if why == "forbidden"));
    let (outcome, entry, _) = m.done(PERSON, &decide(&p, true));
    assert_eq!(outcome, Outcome::Approved);
    let e = &m.shelf.entries[&entry.unwrap()];
    assert_eq!(e.trust, Trust::Confirmed);
    assert_eq!(e.author, RUN);
    assert_eq!(e.decided_by.as_deref(), Some(PERSON));
    let again = m.run(PERSON, &decide(&p, true));
    assert!(matches!(again, Ack::Refused { .. }), "applied once");
}

#[test]
fn a_person_writes_team_memory_and_runs_write_personal_memory_directly() {
    let mut m = Mem::new();
    let (o, e, _) = m.done(PERSON, &lesson(Scope::Team, "a"));
    assert_eq!(o, Outcome::Active);
    assert_eq!(m.shelf.entries[&e.unwrap()].trust, Trust::Human);
    let (o, e, _) = m.done(RUN, &lesson(Scope::Personal, "b"));
    assert_eq!(o, Outcome::Active);
    assert_eq!(m.shelf.entries[&e.unwrap()].trust, Trust::Agent);
}

#[test]
fn the_same_lesson_is_refused_while_remembered_proposed_or_lately_rejected() {
    let mut m = Mem::new();
    m.done(PERSON, &lesson(Scope::Team, "kept"));
    let dup = m.run(RUN, &lesson(Scope::Team, "kept"));
    assert!(
        matches!(dup, Ack::Refused { ref message, .. } if message.starts_with("already remembered as #"))
    );
    let (_, _, p) = m.done(RUN, &lesson(Scope::Team, "open"));
    let open = m.run("run:r-2", &lesson(Scope::Team, "open"));
    assert!(
        matches!(open, Ack::Refused { ref message, .. } if message.starts_with("already proposed"))
    );
    m.done(PERSON, &decide(&p.unwrap(), false));
    assert!(matches!(
        m.run(RUN, &lesson(Scope::Team, "open")),
        Ack::Refused { .. }
    ));
    m.at += REJECTION_HOLD_MS;
    assert_eq!(
        m.done(RUN, &lesson(Scope::Team, "open")).0,
        Outcome::Proposed
    );
}

#[test]
fn supersede_and_retire_end_the_old_entry() {
    let mut m = Mem::new();
    let old = m.done(PERSON, &lesson(Scope::Team, "v1")).1.unwrap();
    let Op::Save(mut new) = lesson(Scope::Team, "v2") else {
        unreachable!()
    };
    new.supersedes = Some(m.shelf.entries[&old].handle.clone());
    let (_, _, p) = m.done(RUN, &Op::Save(new));
    let (_, newer, _) = m.done(PERSON, &decide(&p.unwrap(), true));
    let gone = &m.shelf.entries[&old];
    assert_eq!(
        (gone.status, gone.reason),
        (Status::Retired, Some(Reason::Superseded))
    );
    assert_eq!(gone.superseded_by, newer);
    let newer = newer.unwrap();
    let retire = Op::Retire {
        entry: newer.clone(),
        reason: "wrong".into(),
    };
    let (o, _, p) = m.done(RUN, &retire);
    assert_eq!(o, Outcome::Proposed);
    assert!(
        matches!(m.run("run:r-2", &retire), Ack::Refused { .. }),
        "one retire at a time"
    );
    assert_eq!(m.shelf.entries[&newer].status, Status::Active);
    m.done(PERSON, &decide(&p.unwrap(), true));
    assert_eq!(m.shelf.entries[&newer].reason, Some(Reason::Forgotten));
    assert_eq!(
        m.shelf
            .proposals
            .values()
            .filter(|p| p.state == ProposalState::Approved)
            .count(),
        2
    );
}
