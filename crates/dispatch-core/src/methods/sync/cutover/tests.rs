//! The cutover against an in-process core and a recorded team
//! (`integrate/src/linear/fixtures/team.json`). No test reaches Linear.

use std::collections::BTreeSet;
use std::sync::Arc;

use integrate::linear::export::Export;
use integrate::linear::plan;
use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use serde_json::{Value, json};

use super::{apply, have};
use crate::homes::Homes;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    homes: Arc<Homes>,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
    keys: tempfile::TempDir,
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
            json!({ "path": core.folder.path(), "name": "dis" }),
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

    /// Plan the team against the board as it is now.
    fn plan(&self, elsewhere: &[&str]) -> plan::Plan {
        let (ctx, board) = (self.ctx(), self.board());
        let project = Board::project(&ctx, "dis").unwrap();
        let elsewhere: BTreeSet<String> = elsewhere.iter().map(|s| (*s).to_owned()).collect();
        plan::plan(&team(), &have(&board, &ctx, &project, elsewhere).unwrap())
    }

    fn apply(&self, planned: &plan::Plan) -> super::Applied {
        let (ctx, board) = (self.ctx(), self.board());
        let project = Board::project(&ctx, "dis").unwrap();
        apply(&board, &ctx, &project, planned)
    }

    fn tasks(&self) -> Vec<Value> {
        let list = self.call("task.list", json!({ "project": "dis", "all": true }));
        list["tasks"].as_array().unwrap().clone()
    }

    fn task(&self, id: &str) -> Value {
        self.call("task.get", json!({ "project": "dis", "id": id }))
    }
}

fn team() -> Export {
    serde_json::from_str(include_str!(
        "../../../../../integrate/src/linear/fixtures/team.json"
    ))
    .unwrap()
}

#[test]
fn a_team_comes_over_once_and_applying_it_again_changes_nothing() {
    let core = Core::new();
    let first = core.plan(&["linear:i-50"]);
    let done = core.apply(&first);
    assert_eq!(done.errors, Vec::<String>::new());
    assert_eq!(done.done, first.steps.len());

    // Linear's numbers are the keys; the counter starts past the highest.
    let login = core.task("lin-i-12");
    assert_eq!(login["fields"]["number"], 12, "{login}");
    assert_eq!(login["fields"]["external"], "linear:i-12");
    assert_eq!(login["fields"]["assignee"], "ada");
    assert_eq!(login["fields"]["blockedBy"], json!([]));
    assert_eq!(core.task("lin-i-40")["fields"]["parent"], "lin-i-12");
    assert_eq!(
        core.task("lin-i-40")["fields"]["blockedBy"],
        json!(["lin-i-12"])
    );
    let next = core.call("task.create", json!({ "project": "dis", "title": "after" }));
    assert_eq!(next["task"]["fields"]["number"], 42, "{next}");
    let before: Vec<Value> = core.tasks();
    assert!(
        before
            .iter()
            .all(|t| t["fields"]["external"] != "linear:i-50"),
        "another project links it"
    );

    // A fresh plan finds nothing; the first plan, applied again, adds nothing.
    let again = core.plan(&["linear:i-50"]);
    assert_eq!(again.steps, [], "{:#?}", again.steps);
    let twice = core.apply(&first);
    let after = core.tasks();
    assert_eq!(before.len(), after.len(), "{twice:?}");
    let records = |t: &Value| core.task(t["id"].as_str().unwrap())["records"].clone();
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(records(b), records(a), "{}", b["id"]);
    }
    assert_eq!(core.plan(&["linear:i-50"]).steps, []);
}
