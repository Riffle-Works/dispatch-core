//! Linear beyond the plain pass, over an in-memory board and tracker:
//! edits as the signed-in person, labels made in Linear, projects and
//! milestones (`passes`); export with a cap, coverage, capacity and import
//! (`asked`).

mod asked;
mod parity;
mod passes;
mod structure;

use home::model::StatusModel;
use integrate::containers::{ContainerSummary, Containers};
use integrate::engine::{Acting, Pass, Summary};
use integrate::export::{self, Coverage, Left, Scope};
use integrate::fake::{FakeBoard, FakeTracker};
use integrate::map::Mapping;
use integrate::merge::Values;
use integrate::state::SyncState;
use integrate::tracker::Provider;
use integrate::workspace::{ContainerKind, Counts, TeamCount, Workspace};
use serde_json::{Value, json};

const T0: i64 = 1_794_416_400_000;
const WYAT: &str = "human:wyat";

struct World {
    board: FakeBoard,
    tracker: FakeTracker,
    state: SyncState,
    mapping: Mapping,
    model: StatusModel,
}

fn values(v: Value) -> Values {
    serde_json::from_value(v).unwrap()
}

impl World {
    fn linked() -> World {
        let pairs = [
            ("ready", "Todo"),
            ("working", "In Progress"),
            ("landed", "Done"),
        ];
        let mut w = World {
            board: FakeBoard::new(T0),
            tracker: FakeTracker::new(Provider::Linear, T0),
            state: SyncState::default(),
            mapping: Mapping {
                statuses: pairs
                    .iter()
                    .map(|(l, r)| ((*l).into(), (*r).into()))
                    .collect(),
                states: pairs.iter().map(|(_, r)| (*r).into()).collect(),
                ..Mapping::default()
            },
            model: StatusModel::default(),
        };
        assert!(w.pass(false).baseline);
        w
    }

    fn now(&self) -> i64 {
        self.board.now.max(*self.tracker.now.borrow()) + 1
    }

    fn pass_as(&mut self, person: Option<&str>) -> Summary {
        let now = self.now();
        let as_person = person.map(|p| self.tracker.as_person(p));
        Pass {
            local: &mut self.board,
            tracker: &self.tracker,
            model: &self.model,
            mapping: &self.mapping,
            state: &mut self.state,
            now_ms: now,
            person: as_person.as_ref().map(|t| Acting {
                actor: WYAT,
                tracker: t,
            }),
        }
        .run(false)
    }

    fn pass(&mut self, import: bool) -> Summary {
        let now = self.now();
        Pass {
            local: &mut self.board,
            tracker: &self.tracker,
            model: &self.model,
            mapping: &self.mapping,
            state: &mut self.state,
            now_ms: now,
            person: None,
        }
        .run(import)
    }

    fn import(&mut self) -> Summary {
        let now = self.now();
        Pass {
            local: &mut self.board,
            tracker: &self.tracker,
            model: &self.model,
            mapping: &self.mapping,
            state: &mut self.state,
            now_ms: now,
            person: None,
        }
        .import()
    }

    fn containers(&mut self, import: bool) -> ContainerSummary {
        let now = self.now();
        Containers {
            local: &mut self.board,
            workspace: &self.tracker,
            state: &mut self.state,
            now_ms: now,
            people: &self.mapping.people,
        }
        .run(import)
    }

    fn later(&mut self) {
        let t = self.now() + 5000;
        self.board.now = t;
        *self.tracker.now.borrow_mut() = t + 1000;
    }

    fn task(&mut self, id: &str, fields: Value) {
        self.later();
        let mut f = values(json!({
            "title": id, "body": "", "status": "ready", "kind": "task",
            "priority": "none", "labels": [], "assignee": "none"
        }));
        f.extend(values(fields));
        self.board.add(id, f);
    }

    fn issue_of(&self, task: &str) -> String {
        let ext = self.board.value(task, "external");
        ext.as_str().unwrap().split_once(':').unwrap().1.to_owned()
    }
}

impl World {
    /// A world whose first pass has not run.
    fn new_unlinked() -> World {
        let mut w = World::linked();
        w.state = SyncState::default();
        w.tracker.calls.borrow_mut().clear();
        w
    }
}
