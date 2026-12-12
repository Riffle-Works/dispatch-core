//! The old daemon's docs fixtures (`packages/server/test/docs/`), ported:
//! the same inputs give the same outcomes.

use docs::model::{Cause, ProposalState};
use docs::ops::DocOp;
use docs::{Ack, Library, NewDoc, NewLink, Op, Outcome, Refusal, Rel, Scope, Status};
use sequence::Stamp;

const OWNER: &str = "human:wyat";
const DECIDER: &str = "human:bob";
const RUN: &str = "run:r-1";
const AGENT: &str = "agent:wyat/claude-code.mac";

struct Lib {
    lib: Library,
    n: i64,
}

impl Lib {
    fn new() -> Lib {
        Lib {
            lib: Library::default(),
            n: 0,
        }
    }

    fn run(&mut self, actor: &str, op: &Op) -> Ack {
        self.n += 1;
        let stamp = Stamp {
            seq: u64::try_from(self.n).unwrap(),
            at_ms: 1_000 * self.n,
            actor: actor.into(),
            cid: format!("c{}", self.n),
        };
        let known = |kind: &str, id: &str| kind == "task" && id.starts_with("t-");
        let before = self.lib.clone();
        let (ack, events) = docs::apply(&mut self.lib, &stamp, op, &known);
        if events.is_empty() {
            assert_eq!(before, self.lib, "no event, yet the library changed");
        }
        ack
    }

    fn ok(&mut self, actor: &str, op: &Op) -> (String, u32, Outcome, Option<String>) {
        match self.run(actor, op) {
            Ack::Done {
                doc,
                n,
                outcome,
                proposal,
                ..
            } => (doc, n, outcome, proposal),
            Ack::Refused(r) => panic!("refused: {r:?}"),
        }
    }

    fn create(&mut self, actor: &str, title: &str, body: &str) -> String {
        self.ok(
            actor,
            &Op::Create(NewDoc {
                slug: None,
                title: title.into(),
                body: body.into(),
                scope: Scope::Team,
                links: vec![],
                origin: None,
                parent: None,
            }),
        )
        .0
    }

    fn body(&self, id: &str) -> &str {
        &self.lib.docs[id].head().body
    }

    /// `acceptedSpec()`: a spec for t-1, accepted.
    fn accepted_spec(&mut self) -> String {
        let id = self
            .ok(
                OWNER,
                &Op::Create(NewDoc {
                    slug: None,
                    title: "Spec".into(),
                    body: "# Spec\n## API\nv1\n## Risks\nnone\n".into(),
                    scope: Scope::Team,
                    links: vec![NewLink {
                        target: "task:t-1".into(),
                        rel: Rel::Spec,
                    }],
                    origin: None,
                    parent: None,
                }),
            )
            .0;
        self.ok(
            OWNER,
            &Op::Status {
                doc: id.clone(),
                status: Status::Accepted,
            },
        );
        id
    }
}

fn section(name: &str, text: &str) -> Vec<DocOp> {
    vec![DocOp::ReplaceSection {
        section: name.into(),
        text: text.into(),
    }]
}

fn edit(doc: &str, ops: Vec<DocOp>) -> Op {
    Op::Edit {
        doc: doc.into(),
        ops,
        base: None,
    }
}

fn save(doc: &str, base: u32, body: &str) -> Op {
    Op::Save {
        doc: doc.into(),
        body: body.into(),
        title: None,
        base,
    }
}

#[test]
fn a_runs_edit_to_an_accepted_doc_is_proposed_not_applied() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let first = l.ok(RUN, &edit(&id, section("## API", "v2")));
    assert_eq!(first.2, Outcome::Proposed);
    let again = l.ok(RUN, &edit(&id, section("## Risks", "some")));
    assert_eq!(again.3, first.3, "a second edit extends the same proposal");
    assert_eq!(l.body(&id), "# Spec\n## API\nv1\n## Risks\nnone\n");
    let doc = &l.lib.docs[&id];
    assert!(doc.revisions.iter().all(|r| r.cause != Cause::Proposal));
    let p = &doc.proposals[first.3.as_deref().unwrap()];
    assert_eq!(p.body, "# Spec\n## API\nv2\n## Risks\nsome\n");
}

#[test]
fn a_persons_edit_to_an_accepted_doc_is_saved() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    assert_eq!(
        l.ok(DECIDER, &edit(&id, section("## API", "v2"))).2,
        Outcome::Saved
    );
}

#[test]
fn approving_over_a_moved_head_merges_and_clears_review() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let p = l
        .ok(RUN, &edit(&id, section("## API", "run v2")))
        .3
        .unwrap();
    l.ok(DECIDER, &edit(&id, section("## Risks", "human risk")));
    l.ok(DECIDER, &Op::Review { doc: id.clone() });
    let out = l.ok(
        DECIDER,
        &Op::Decide {
            doc: id.clone(),
            proposal: p.clone(),
            approve: true,
            reason: None,
        },
    );
    assert_eq!(out.2, Outcome::Approved);
    assert_eq!(
        l.body(&id),
        "# Spec\n## API\nrun v2\n## Risks\nhuman risk\n"
    );
    let doc = &l.lib.docs[&id];
    assert!(!doc.unreviewed());
    assert_eq!(doc.head().cause, Cause::Approve);
    assert_eq!(doc.proposals[&p].state, ProposalState::Approved);
}

#[test]
fn a_conflicting_approval_fails_and_stores_nothing() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let p = l.ok(RUN, &edit(&id, section("## API", "run"))).3.unwrap();
    l.ok(DECIDER, &edit(&id, section("## API", "human")));
    let head = l.lib.docs[&id].head().n;
    let out = l.run(
        DECIDER,
        &Op::Decide {
            doc: id.clone(),
            proposal: p.clone(),
            approve: true,
            reason: None,
        },
    );
    let Ack::Done {
        outcome, reason, ..
    } = out
    else {
        panic!("{out:?}")
    };
    assert_eq!(outcome, Outcome::Failed);
    assert_eq!(reason.as_deref(), Some("conflicts with rev 2"));
    assert_eq!(l.lib.docs[&id].head().n, head);
    assert_eq!(l.lib.docs[&id].proposals[&p].state, ProposalState::Failed);
}

#[test]
fn a_rejection_keeps_the_reason_and_changes_nothing_else() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let p = l.ok(RUN, &edit(&id, section("## API", "v2"))).3.unwrap();
    l.ok(
        DECIDER,
        &Op::Decide {
            doc: id.clone(),
            proposal: p.clone(),
            approve: false,
            reason: Some("keep the v1 shape".into()),
        },
    );
    let prop = &l.lib.docs[&id].proposals[&p];
    assert_eq!(prop.state, ProposalState::Rejected);
    assert_eq!(prop.decided_by.as_deref(), Some(DECIDER));
    assert_eq!(prop.reason.as_deref(), Some("keep the v1 shape"));
    assert_eq!(l.body(&id), "# Spec\n## API\nv1\n## Risks\nnone\n");
}

#[test]
fn reopening_withdraws_proposals_and_a_late_approval_is_refused() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let p = l.ok(RUN, &edit(&id, section("## API", "v2"))).3.unwrap();
    l.ok(
        OWNER,
        &Op::Status {
            doc: id.clone(),
            status: Status::Draft,
        },
    );
    let prop = &l.lib.docs[&id].proposals[&p];
    assert_eq!(prop.state, ProposalState::Withdrawn);
    assert_eq!(
        prop.reason.as_deref(),
        Some("the doc was reopened as a draft; write to it directly")
    );
    let late = l.run(
        DECIDER,
        &Op::Decide {
            doc: id,
            proposal: p,
            approve: true,
            reason: None,
        },
    );
    assert!(
        matches!(late, Ack::Refused(Refusal::Invalid { ref message }) if message == "the proposal is withdrawn; nothing changed"),
        "{late:?}"
    );
}

#[test]
fn only_a_person_decides() {
    let mut l = Lib::new();
    let id = l.accepted_spec();
    let p = l.ok(RUN, &edit(&id, section("## API", "v2"))).3.unwrap();
    let out = l.run(
        AGENT,
        &Op::Decide {
            doc: id,
            proposal: p,
            approve: true,
            reason: None,
        },
    );
    assert!(
        matches!(out, Ack::Refused(Refusal::Forbidden { .. })),
        "{out:?}"
    );
}

#[test]
fn a_stale_save_merges_cleanly_into_two_revisions() {
    let mut l = Lib::new();
    let id = l.create(OWNER, "Doc", "a\nb\nc\nd\ne\n");
    l.ok(RUN, &save(&id, 1, "A\nb\nc\nd\ne\n"));
    let Ack::Done {
        outcome, mine, n, ..
    } = l.run("human:alice", &save(&id, 1, "a\nb\nc\nd\nE\n"))
    else {
        panic!()
    };
    assert_eq!((outcome, mine, n), (Outcome::Merged, Some(3), 4));
    assert_eq!(l.body(&id), "A\nb\nc\nd\nE\n");
    let doc = &l.lib.docs[&id];
    let history: Vec<(u32, Cause)> = doc.revisions.iter().rev().map(|r| (r.n, r.cause)).collect();
    assert_eq!(
        history,
        [
            (4, Cause::Merge),
            (3, Cause::Save),
            (2, Cause::Save),
            (1, Cause::Create)
        ]
    );
    assert_eq!(doc.head().author, "human:alice");
    assert_eq!(doc.head().summary, "merged with rev 2 by run:r-1");
    assert_eq!(
        doc.revision(3).unwrap().parents,
        [doc.revision(1).unwrap().id.clone()]
    );
    assert!(doc.unreviewed(), "the run's text is still unreviewed");
}

#[test]
fn a_conflicting_save_stores_nothing_and_shows_the_hunks() {
    let mut l = Lib::new();
    let id = l.create(OWNER, "Doc", "a\nb\nc\nd\ne\n");
    l.ok(RUN, &save(&id, 1, "a\nb\nRUN\nd\ne\n"));
    let out = l.run("human:alice", &save(&id, 1, "a\nb\nHUMAN\nd\ne\n"));
    let Ack::Refused(Refusal::Conflict { hunks, marked, .. }) = out else {
        panic!("{out:?}")
    };
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].line, 3);
    assert_eq!(hunks[0].head, ["RUN\n"]);
    assert_eq!(hunks[0].mine, ["HUMAN\n"]);
    assert!(marked.contains("<<<<<<< head (rev 2, run:r-1)\n"));
    assert!(marked.contains(">>>>>>> yours\n"));
    assert_eq!(l.lib.docs[&id].revisions.len(), 2);
}

#[test]
fn saving_the_same_body_stores_nothing() {
    let mut l = Lib::new();
    let id = l.create(OWNER, "Doc", "a\n");
    assert_eq!(l.ok(OWNER, &save(&id, 1, "a\n")).2, Outcome::Unchanged);
    let foreign = l.run(OWNER, &save(&id, 9, "b\n"));
    assert!(matches!(foreign, Ack::Refused(Refusal::Invalid { .. })));
}

#[test]
fn agent_text_stays_unreviewed_until_a_review() {
    let mut l = Lib::new();
    let id = l.create(AGENT, "Notes", "agent text\n");
    l.ok(
        OWNER,
        &edit(
            &id,
            vec![DocOp::Append {
                text: "human".into(),
                section: None,
            }],
        ),
    );
    assert!(
        l.lib.docs[&id].unreviewed(),
        "a human save does not clear it"
    );
    l.ok(OWNER, &Op::Review { doc: id.clone() });
    assert!(!l.lib.docs[&id].unreviewed());
    let human = l.create(OWNER, "Mine", "x\n");
    assert!(!l.lib.docs[&human].unreviewed());
}

#[test]
fn a_task_has_one_spec_and_an_accepted_one_moves_only_for_a_person() {
    let mut l = Lib::new();
    let spec = l.accepted_spec();
    let other = l.create(RUN, "Other", "x\n");
    let link = |replace| Op::Link {
        doc: other.clone(),
        target: "task:t-1".into(),
        rel: Rel::Spec,
        remove: false,
        replace,
    };
    assert!(matches!(
        l.run(RUN, &link(false)),
        Ack::Refused(Refusal::Invalid { .. })
    ));
    assert!(matches!(
        l.run(RUN, &link(true)),
        Ack::Refused(Refusal::Forbidden { .. })
    ));
    l.ok(OWNER, &link(true));
    assert_eq!(l.lib.docs[&spec].links, []);
    let plan = Op::Link {
        doc: other.clone(),
        target: "task:t-1".into(),
        rel: Rel::Plan,
        remove: false,
        replace: false,
    };
    l.ok(RUN, &plan);
    let unknown = Op::Link {
        doc: other,
        target: "task:x-9".into(),
        rel: Rel::Context,
        remove: false,
        replace: false,
    };
    assert!(matches!(
        l.run(RUN, &unknown),
        Ack::Refused(Refusal::NotFound { .. })
    ));
}

#[test]
fn slugs_are_derived_suffixed_and_never_reused() {
    let mut l = Lib::new();
    let a = l.create(OWNER, "Auth plan", "x\n");
    let b = l.create(OWNER, "Auth plan", "y\n");
    assert_eq!(l.lib.docs[&b].slug, "auth-plan-2");
    l.ok(
        OWNER,
        &Op::Rename {
            doc: a.clone(),
            slug: "auth".into(),
        },
    );
    assert_eq!(
        l.lib.resolve("auth-plan").unwrap().id,
        a,
        "the old slug still resolves"
    );
    let taken = l.run(
        OWNER,
        &Op::Rename {
            doc: b,
            slug: "auth-plan".into(),
        },
    );
    assert!(matches!(taken, Ack::Refused(Refusal::Invalid { .. })));
}

#[test]
fn an_archived_doc_is_read_only_until_restored() {
    let mut l = Lib::new();
    let id = l.create(OWNER, "Old", "x\n");
    l.ok(
        OWNER,
        &Op::Status {
            doc: id.clone(),
            status: Status::Archived,
        },
    );
    assert!(matches!(
        l.run(OWNER, &save(&id, 1, "y\n")),
        Ack::Refused(_)
    ));
    l.ok(
        OWNER,
        &Op::Status {
            doc: id.clone(),
            status: Status::Draft,
        },
    );
    assert_eq!(l.ok(OWNER, &save(&id, 1, "y\n")).2, Outcome::Saved);
}

#[test]
fn changing_an_accepted_specs_rel_is_a_persons_call() {
    let mut l = Lib::new();
    let spec = l.accepted_spec();
    let demote = Op::Link {
        doc: spec.clone(),
        target: "task:t-1".into(),
        rel: Rel::Context,
        remove: false,
        replace: false,
    };
    assert!(matches!(
        l.run(RUN, &demote),
        Ack::Refused(Refusal::Forbidden { .. })
    ));
    assert_eq!(
        l.lib.docs[&spec].links[0].rel,
        Rel::Spec,
        "the spec link stayed"
    );
    l.ok(OWNER, &demote);
    assert_eq!(l.lib.docs[&spec].links[0].rel, Rel::Context);
}
