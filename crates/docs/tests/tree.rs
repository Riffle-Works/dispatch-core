//! Docs as a tree: pages under a parent, their order, moving one, what a
//! deleted doc's pages become, and reverting to an older revision.

use docs::model::Cause;
use docs::tree::{Node, tree};
use docs::{Ack, Library, NewDoc, Op, Outcome, Refusal, Scope, Status};
use sequence::Stamp;

const OWNER: &str = "human:wyat";
const RUN: &str = "run:r-1";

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
        let known = |_: &str, _: &str| true;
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

    fn refused(&mut self, op: &Op) -> Refusal {
        match self.run(OWNER, op) {
            Ack::Refused(r) => r,
            ack => panic!("not refused: {ack:?}"),
        }
    }

    fn create(&mut self, title: &str, parent: Option<&str>) -> String {
        self.ok(
            OWNER,
            &Op::Create(NewDoc {
                slug: None,
                title: title.into(),
                body: format!("# {title}\n"),
                scope: Scope::Team,
                links: vec![],
                origin: None,
                parent: parent.map(str::to_owned),
            }),
        )
        .0
    }

    /// The tree as titles: `A(B(C) D)`.
    fn shape(&self) -> String {
        fn walk(lib: &Library, nodes: &[Node]) -> String {
            nodes
                .iter()
                .map(|n| {
                    let title = &lib.docs[&n.id].head().title;
                    if n.children.is_empty() {
                        title.clone()
                    } else {
                        format!("{title}({})", walk(lib, &n.children))
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
        walk(&self.lib, &tree(&self.lib, &|_| true))
    }
}

fn mv(doc: &str, parent: Option<&str>, before: Option<&str>) -> Op {
    Op::Move {
        doc: doc.into(),
        parent: parent.map(str::to_owned),
        before: before.map(str::to_owned),
    }
}

#[test]
fn a_tree_three_deep_lists_in_order() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let b = l.create("B", Some(&a));
    l.create("C", Some(&b));
    l.create("D", Some(&a));
    l.create("E", None);
    assert_eq!(l.shape(), "A(B(C) D) E");
    assert_eq!(l.lib.docs[&b].parent.as_deref(), Some(a.as_str()));
}

#[test]
fn a_page_under_a_missing_parent_is_refused() {
    let mut l = Lib::new();
    let r = l.refused(&Op::Create(NewDoc {
        slug: None,
        title: "X".into(),
        body: String::new(),
        scope: Scope::Team,
        links: vec![],
        origin: None,
        parent: Some("nope".into()),
    }));
    assert!(matches!(r, Refusal::NotFound { .. }), "{r:?}");
}

#[test]
fn move_places_a_doc_before_a_sibling_or_last() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let b = l.create("B", None);
    let c = l.create("C", None);
    l.ok(OWNER, &mv(&c, None, Some(&a)));
    assert_eq!(l.shape(), "C A B");
    l.ok(OWNER, &mv(&c, None, Some(&b)));
    assert_eq!(l.shape(), "A C B");
    l.ok(OWNER, &mv(&a, Some(&b), None));
    assert_eq!(l.shape(), "C B(A)");
    l.ok(OWNER, &mv(&a, None, None));
    assert_eq!(l.shape(), "C B A");
    let (.., outcome, _) = l.ok(OWNER, &mv(&a, None, None));
    assert_eq!(outcome, Outcome::Unchanged);
}

#[test]
fn many_moves_to_one_place_keep_the_order() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let z = l.create("Z", None);
    let mut last = z.clone();
    // Each lands just before the one before it, halving the gap each time.
    for i in 0..80 {
        let d = l.create(&format!("d{i}"), None);
        l.ok(OWNER, &mv(&d, None, Some(&last)));
        last = d;
    }
    let top = tree(&l.lib, &|_| true);
    assert_eq!(top[0].id, a);
    assert_eq!(top[1].id, last);
    assert_eq!(top.last().unwrap().id, z);
}

#[test]
fn a_doc_cannot_move_under_itself_or_its_pages() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let b = l.create("B", Some(&a));
    let c = l.create("C", Some(&b));
    for parent in [&a, &c] {
        let r = l.refused(&mv(&a, Some(parent), None));
        assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    }
    let r = l.refused(&mv(&c, Some(&a), Some(&c)));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    // `before` must be a page of the new parent.
    let r = l.refused(&mv(&c, None, Some(&b)));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    assert_eq!(l.shape(), "A(B(C))");
}

#[test]
fn deleting_a_parent_moves_its_pages_into_its_place() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let b = l.create("B", Some(&a));
    l.create("C1", Some(&b));
    l.create("C2", Some(&b));
    l.create("D", Some(&a));
    l.ok(OWNER, &Op::Delete { doc: b.clone() });
    assert_eq!(l.shape(), "A(C1 C2 D)");
    l.ok(OWNER, &Op::Delete { doc: a });
    assert_eq!(l.shape(), "C1 C2 D");
}

#[test]
fn archived_docs_leave_the_tree_and_their_pages_take_their_place() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    let b = l.create("B", Some(&a));
    l.create("C", Some(&b));
    l.ok(
        OWNER,
        &Op::Status {
            doc: b,
            status: Status::Archived,
        },
    );
    let live = tree(&l.lib, &|d| d.status != Status::Archived);
    assert_eq!(live.len(), 1);
    assert_eq!(l.lib.docs[&live[0].children[0].id].head().title, "C");
}

#[test]
fn revert_makes_a_new_revision_with_the_old_text() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    l.ok(
        OWNER,
        &Op::Save {
            doc: a.clone(),
            body: "two\n".into(),
            title: Some("A2".into()),
            base: 1,
        },
    );
    let (_, n, outcome, _) = l.ok(
        OWNER,
        &Op::Revert {
            doc: a.clone(),
            rev: 1,
        },
    );
    assert_eq!((n, outcome), (3, Outcome::Saved));
    let head = l.lib.docs[&a].head();
    assert_eq!(head.body, "# A\n");
    assert_eq!(head.title, "A");
    assert_eq!(head.cause, Cause::Revert);
    assert_eq!(head.summary, "reverted to rev 1");
    let (.., outcome, _) = l.ok(
        OWNER,
        &Op::Revert {
            doc: a.clone(),
            rev: 3,
        },
    );
    assert_eq!(outcome, Outcome::Unchanged);
    let r = l.refused(&Op::Revert { doc: a, rev: 9 });
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
}

#[test]
fn a_runs_revert_of_an_accepted_team_doc_is_proposed() {
    let mut l = Lib::new();
    let a = l.create("A", None);
    l.ok(
        OWNER,
        &Op::Save {
            doc: a.clone(),
            body: "two\n".into(),
            title: None,
            base: 1,
        },
    );
    l.ok(
        OWNER,
        &Op::Status {
            doc: a.clone(),
            status: Status::Accepted,
        },
    );
    let (_, n, outcome, proposal) = l.ok(
        RUN,
        &Op::Revert {
            doc: a.clone(),
            rev: 1,
        },
    );
    assert_eq!((n, outcome), (2, Outcome::Proposed));
    assert!(proposal.is_some());
    assert_eq!(l.lib.docs[&a].head().body, "two\n");
}
