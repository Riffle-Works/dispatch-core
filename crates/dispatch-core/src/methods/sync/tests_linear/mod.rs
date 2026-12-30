//! Linear beyond the pass, through the real board and the machine
//! database, with the in-memory tracker in place of Linear: the person's
//! sign-in (`sign_in`), and their edits, export, import, coverage,
//! projects, labels, watches and sharing a doc (`board`). No test reaches
//! Linear.

mod board;
mod connect;
mod containers;
mod listen;
mod sign_in;
mod structure;

use std::sync::Arc;

use integrate::engine::{Acting, Summary};
use integrate::export::Scope;
use integrate::fake::FakeTracker;
use integrate::http::Canned;
use integrate::linear::export::Initiative;
use integrate::tracker::Provider;
use integrate::workspace::{ContainerKind, DocTarget, Viewer};
use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use serde_json::{Value, json};

use super::extras::{ExportParams, coverage_of, export_with, import_with};
use super::run::{Remote, pass_with};
use super::{person, store};
use crate::homes::Homes;
use crate::methods::task::board::Board;
use crate::team::store::Secrets;

struct Core {
    kernel: Kernel,
    homes: Arc<Homes>,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
    keys: tempfile::TempDir,
}

fn me() -> String {
    format!(
        "human:{}",
        std::env::var("USER").unwrap_or_else(|_| "operator".into())
    )
}

impl Core {
    fn new() -> Core {
        let dir = tempfile::tempdir().unwrap();
        let homes = Arc::new(Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let core = Core {
            kernel,
            homes,
            _dir: dir,
            folder: tempfile::tempdir().unwrap(),
            keys: tempfile::tempdir().unwrap(),
        };
        core.call(
            "project.add",
            json!({ "path": core.folder.path(), "name": "p" }),
        );
        core.call("sync.take", json!({ "project": "p" }));
        core.call(
            "integrate.connect",
            json!({
                "project": "p", "provider": "linear", "token": "test-token", "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
                "states": ["Todo", "In Progress", "Done"],
                "statuses": { "ready": "Todo", "working": "In Progress", "landed": "Done" },
            }),
        );
        core
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        }
    }

    fn board(&self) -> Board {
        Board {
            homes: self.homes.clone(),
            links: crate::links::Links::new(self.keys.path()),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
        }
    }

    fn linked(&self) -> store::Linked {
        let ctx = self.ctx();
        let project = Board::project(&ctx, "p").unwrap();
        self.kernel
            .read(|c| store::one(c, &project.id, Provider::Linear))
            .unwrap()
            .unwrap()
    }

    /// One pass, as the person `who` when given.
    fn pass(&self, fake: &FakeTracker, who: Option<&str>) -> integrate::engine::Summary {
        let (ctx, board) = (self.ctx(), self.board());
        let project = Board::project(&ctx, "p").unwrap();
        let mut linked = self.linked();
        let actor = me();
        let as_person = who.map(|w| fake.as_person(w));
        let remote = Remote {
            tracker: fake,
            workspace: Some(fake),
            person: as_person.as_ref().map(|t| Acting {
                actor: &actor,
                tracker: t,
            }),
        };
        pass_with(&board, &ctx, &project, &mut linked, remote, false).unwrap()
    }

    fn create(&self, title: &str) -> String {
        let made = self.call(
            "task.create",
            json!({ "project": "p", "title": title, "status": "ready" }),
        );
        made["task"]["id"].as_str().unwrap().to_owned()
    }

    fn field(&self, id: &str, field: &str) -> Value {
        self.call("task.get", json!({ "project": "p", "id": id }))["fields"][field].clone()
    }

    fn issue_of(&self, id: &str) -> String {
        self.field(id, "external").as_str().unwrap()[7..].to_owned()
    }

    fn later(fake: &FakeTracker) {
        *fake.now.borrow_mut() = kernel::now_ms() + 60_000;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn fake() -> FakeTracker {
    FakeTracker::new(Provider::Linear, kernel::now_ms())
}
