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
            ack @ Ack::Done { .. } => panic!("not refused: {ack:?}"),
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
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let b = shelf.create("B", Some(&a));
    shelf.create("C", Some(&b));
    shelf.create("D", Some(&a));
    shelf.create("E", None);
    assert_eq!(shelf.shape(), "A(B(C) D) E");
    assert_eq!(shelf.lib.docs[&b].parent.as_deref(), Some(a.as_str()));
}

#[test]
fn a_page_under_a_missing_parent_is_refused() {
    let mut shelf = Lib::new();
    let r = shelf.refused(&Op::Create(NewDoc {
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
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let b = shelf.create("B", None);
    let c = shelf.create("C", None);
    shelf.ok(OWNER, &mv(&c, None, Some(&a)));
    assert_eq!(shelf.shape(), "C A B");
    shelf.ok(OWNER, &mv(&c, None, Some(&b)));
    assert_eq!(shelf.shape(), "A C B");
    shelf.ok(OWNER, &mv(&a, Some(&b), None));
    assert_eq!(shelf.shape(), "C B(A)");
    shelf.ok(OWNER, &mv(&a, None, None));
    assert_eq!(shelf.shape(), "C B A");
    let (.., outcome, _) = shelf.ok(OWNER, &mv(&a, None, None));
    assert_eq!(outcome, Outcome::Unchanged);
}

#[test]
fn many_moves_to_one_place_keep_the_order() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let z = shelf.create("Z", None);
    let mut last = z.clone();
    // Each lands just before the one before it, halving the gap each time.
    for i in 0..80 {
        let d = shelf.create(&format!("d{i}"), None);
        shelf.ok(OWNER, &mv(&d, None, Some(&last)));
        last = d;
    }
    let top = tree(&shelf.lib, &|_| true);
    assert_eq!(top[0].id, a);
    assert_eq!(top[1].id, last);
    assert_eq!(top.last().unwrap().id, z);
}

#[test]
fn a_doc_cannot_move_under_itself_or_its_pages() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let b = shelf.create("B", Some(&a));
    let c = shelf.create("C", Some(&b));
    for parent in [&a, &c] {
        let r = shelf.refused(&mv(&a, Some(parent), None));
        assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    }
    let r = shelf.refused(&mv(&c, Some(&a), Some(&c)));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    // `before` must be a page of the new parent.
    let r = shelf.refused(&mv(&c, None, Some(&b)));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    assert_eq!(shelf.shape(), "A(B(C))");
}

#[test]
fn deleting_a_parent_moves_its_pages_into_its_place() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let b = shelf.create("B", Some(&a));
    shelf.create("C1", Some(&b));
    shelf.create("C2", Some(&b));
    shelf.create("D", Some(&a));
    shelf.ok(OWNER, &Op::Delete { doc: b.clone() });
    assert_eq!(shelf.shape(), "A(C1 C2 D)");
    shelf.ok(OWNER, &Op::Delete { doc: a });
    assert_eq!(shelf.shape(), "C1 C2 D");
}

#[test]
fn archived_docs_leave_the_tree_and_their_pages_take_their_place() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    let b = shelf.create("B", Some(&a));
    shelf.create("C", Some(&b));
    shelf.ok(
        OWNER,
        &Op::Status {
            doc: b,
            status: Status::Archived,
        },
    );
    let live = tree(&shelf.lib, &|d| d.status != Status::Archived);
    assert_eq!(live.len(), 1);
    assert_eq!(shelf.lib.docs[&live[0].children[0].id].head().title, "C");
}

#[test]
fn revert_makes_a_new_revision_with_the_old_text() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    shelf.ok(
        OWNER,
        &Op::Save {
            doc: a.clone(),
            body: "two\n".into(),
            title: Some("A2".into()),
            base: 1,
        },
    );
    let (_, n, outcome, _) = shelf.ok(
        OWNER,
        &Op::Revert {
            doc: a.clone(),
            rev: 1,
        },
    );
    assert_eq!((n, outcome), (3, Outcome::Saved));
    let head = shelf.lib.docs[&a].head();
    assert_eq!(head.body, "# A\n");
    assert_eq!(head.title, "A");
    assert_eq!(head.cause, Cause::Revert);
    assert_eq!(head.summary, "reverted to rev 1");
    let (.., outcome, _) = shelf.ok(
        OWNER,
        &Op::Revert {
            doc: a.clone(),
            rev: 3,
        },
    );
    assert_eq!(outcome, Outcome::Unchanged);
    let r = shelf.refused(&Op::Revert { doc: a, rev: 9 });
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
}

#[test]
fn a_runs_revert_of_an_accepted_team_doc_is_proposed() {
    let mut shelf = Lib::new();
    let a = shelf.create("A", None);
    shelf.ok(
        OWNER,
        &Op::Save {
            doc: a.clone(),
            body: "two\n".into(),
            title: None,
            base: 1,
        },
    );
    shelf.ok(
        OWNER,
        &Op::Status {
            doc: a.clone(),
            status: Status::Accepted,
        },
    );
    let (_, n, outcome, proposal) = shelf.ok(
        RUN,
        &Op::Revert {
            doc: a.clone(),
            rev: 1,
        },
    );
    assert_eq!((n, outcome), (2, Outcome::Proposed));
    assert!(proposal.is_some());
    assert_eq!(shelf.lib.docs[&a].head().body, "two\n");
}

#[test]
fn a_tree_stops_at_its_depth_however_it_is_reached() {
    let mut shelf = Lib::new();
    let top = shelf.create("top", None);
    let mut at = top.clone();
    for i in 1..docs::tree::MAX_DEPTH {
        at = shelf.create(&format!("d{i}"), Some(&at));
    }
    // A page under the deepest doc is refused.
    let r = shelf.refused(&Op::Create(NewDoc {
        slug: None,
        title: "too deep".into(),
        body: String::new(),
        scope: Scope::Team,
        links: vec![],
        origin: None,
        parent: Some(at.clone()),
    }));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    // So is moving a doc with a page of its own under it.
    let a = shelf.create("a", None);
    shelf.create("b", Some(&a));
    let r = shelf.refused(&mv(&a, Some(&at), None));
    assert!(matches!(r, Refusal::Invalid { .. }), "{r:?}");
    // The cycle check sees past any depth: the top cannot go under the bottom.
    let r = shelf.refused(&mv(&top, Some(&at), None));
    assert!(
        matches!(&r, Refusal::Invalid { message } if message.contains("cannot go under")),
        "{r:?}"
    );
}

#[test]
fn a_chain_deeper_than_the_rules_allow_still_lists_every_doc() {
    // Written past the rules, as an old or foreign library might hold it.
    let mut shelf = Lib::new();
    let first = shelf.create("d0", None);
    let mut ids = vec![first];
    for i in 1..200 {
        ids.push(shelf.create(&format!("d{i}"), None));
    }
    for pair in ids.windows(2) {
        shelf.lib.docs.get_mut(&pair[1]).unwrap().parent = Some(pair[0].clone());
    }
    let all = tree(&shelf.lib, &|_| true);
    assert_eq!(count(&all), 200);
    assert!(all.len() > 1, "a 200-deep chain is cut");
    assert!(depth(&all) <= docs::tree::MAX_DEPTH);
}

fn count(nodes: &[Node]) -> usize {
    nodes.iter().map(|n| 1 + count(&n.children)).sum()
}

fn depth(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|n| 1 + depth(&n.children))
        .max()
        .unwrap_or(0)
}
