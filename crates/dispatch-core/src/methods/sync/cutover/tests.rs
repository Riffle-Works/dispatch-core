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

use integrate::tracker::Provider;

use super::super::run::Remote;
use super::{apply, have};
use crate::homes::Homes;
use crate::methods::task::board::Board;

pub(super) struct Core {
    pub(super) kernel: Kernel,
    homes: Arc<Homes>,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
    keys: tempfile::TempDir,
}

impl Core {
    pub(super) fn new() -> Core {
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

    pub(super) fn call(&self, method: &str, params: Value) -> Value {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    pub(super) fn ctx(&self) -> Ctx<'_> {
        Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        }
    }

    pub(super) fn board(&self) -> Board {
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

    pub(super) fn tasks(&self) -> Vec<Value> {
        let list = self.call("task.list", json!({ "project": "dis", "all": true }));
        list["tasks"].as_array().unwrap().clone()
    }

    fn task(&self, id: &str) -> Value {
        self.call("task.get", json!({ "project": "dis", "id": id }))
    }
}

fn team() -> Export {
    super::team::recorded()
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

#[test]
fn a_linear_link_or_key_opens_the_task() {
    let core = Core::new();
    core.apply(&core.plan(&[]));
    let opened = core.call(
        "linear.open",
        json!({ "url": "https://linear.app/acme/issue/DIS-40/write-the-fix" }),
    );
    assert_eq!(opened["task"], "lin-i-40", "{opened}");
    assert_eq!(opened["key"], "DIS-40");
    let by_key = core.call("linear.open", json!({ "url": "dis-12" }));
    assert_eq!(by_key["task"], "lin-i-12");
    assert_eq!(
        core.call("linear.open", json!({ "url": "DIS-999" })),
        Value::Null
    );
}

#[test]
fn a_cutover_imports_everything_then_stops_syncing() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
        }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let linked = || {
        core.kernel
            .read(|c| super::store::one(c, &project.id, Provider::Linear))
            .unwrap()
    };
    let team = super::team::Team::new();
    let remote = Remote {
        tracker: &team,
        workspace: Some(&team),
        person: None,
    };

    let dry = super::dry_cutover(&board, &ctx, &project, &linked().unwrap(), &team).unwrap();
    assert_eq!(dry.counts["issues"].planned, 4, "{dry:?}");
    assert!(core.tasks().is_empty(), "a dry run changes nothing");

    let first = super::import(
        &board,
        &ctx,
        &project,
        &mut linked().unwrap(),
        remote,
        &team,
        None,
    )
    .unwrap();
    assert_eq!(first.applied.errors, Vec::<String>::new());
    assert_eq!((first.remaining, first.counts["issues"].planned), (0, 4));
    let count = core.tasks().len();
    let mut l = linked().unwrap();
    assert_eq!(
        l.settings.mapping.people["ada"], "u-ada",
        "assignees map both ways"
    );

    let done = super::cutover(&board, &ctx, &project, &mut l, remote, &team, None).unwrap();
    assert!(done.frozen, "{done:?}");
    let imported = done.imported.unwrap();
    assert_eq!(imported.applied.done, 0, "the second import makes nothing");
    assert_eq!(core.tasks().len(), count);
    assert!(linked().is_none(), "the connection is gone");
    assert_eq!(
        core.call("linear.open", json!({ "url": "DIS-12" }))["task"],
        "lin-i-12",
        "the Linear key still opens it"
    );
}

#[test]
fn an_import_brings_projects_and_milestones_even_when_the_sync_leaves_them() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a", "containers": false,
        }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let mut linked = core
        .kernel
        .read(|c| super::store::one(c, &project.id, Provider::Linear))
        .unwrap()
        .unwrap();
    assert!(!linked.settings.mapping.containers);
    let team = super::team::Team::new();
    let launch =
        team.0
            .open_container(integrate::workspace::ContainerKind::Project, "Launch", None);
    team.0.open_container(
        integrate::workspace::ContainerKind::Milestone,
        "Beta",
        Some(&launch),
    );
    let remote = Remote {
        tracker: &team,
        workspace: Some(&team),
        person: None,
    };
    let out = super::import(&board, &ctx, &project, &mut linked, remote, &team, None).unwrap();
    assert_eq!(out.applied.errors, Vec::<String>::new());
    assert_eq!(out.containers.as_ref().map(|c| c.created_local), Some(2));
    let kinds: BTreeSet<(String, String)> = core
        .tasks()
        .iter()
        .filter_map(|t| {
            let kind = t["fields"]["kind"].as_str()?;
            Some((kind.to_owned(), t["fields"]["title"].as_str()?.to_owned()))
        })
        .collect();
    assert!(
        kinds.contains(&("project".into(), "Launch".into())),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("milestone".into(), "Beta".into())),
        "{kinds:?}"
    );
}

#[test]
fn an_import_brings_initiatives_nobody_works_on_yet_and_names_other_teams() {
    use integrate::linear::export::{Initiative, scope_initiatives};
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a", "containers": false,
        }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let mut linked = core
        .kernel
        .read(|c| super::store::one(c, &project.id, Provider::Linear))
        .unwrap()
        .unwrap();
    let all = [
        ("in-new", "Next year", None),
        ("in-far", "Theirs", Some("p-far")),
    ]
    .map(|(id, name, holds)| Initiative {
        id: id.into(),
        name: name.into(),
        status: Some("Planned".into()),
        projects: holds.into_iter().map(String::from).collect(),
        ..Initiative::default()
    });
    let mut export = team();
    export.initiatives.extend(all.clone());
    scope_initiatives(&mut export);
    let team = super::team::Team::of(export);
    *team.0.initiatives.borrow_mut() = all.to_vec();
    let remote = Remote {
        tracker: &team,
        workspace: Some(&team),
        person: None,
    };
    let out = super::import(&board, &ctx, &project, &mut linked, remote, &team, None).unwrap();
    assert_eq!(out.applied.errors, Vec::<String>::new());
    assert_eq!(out.others_initiatives, ["Theirs"]);
    let tasks = core.tasks();
    let named = |title: &str| {
        tasks
            .iter()
            .filter(|t| t["fields"]["title"] == title)
            .count()
    };
    assert_eq!((named("Next year"), named("Theirs")), (1, 0));
    let id = "lin-initiative-in-new";
    let own = core.call("container.get", json!({ "project": "dis", "id": id }));
    assert_eq!(own["status"], "proposed", "{own}");
}

#[test]
fn a_csv_comes_over_once_with_its_keys() {
    let core = Core::new();
    let file = core.folder.path().join("jira.csv");
    std::fs::write(
        &file,
        "Issue key,Summary,Status,Priority,Assignee,Labels,Parent\n\
         DIS-5,Crash on start,In Progress,Highest,ada@example.com,api,\n\
         DIS-6,Find the cause,To Do,,Ada,,DIS-5\n",
    )
    .unwrap();
    let params = json!({ "project": "dis", "file": file });
    let dry = core.call(
        "import.csv",
        json!({ "dryRun": true, "project": "dis", "file": file }),
    );
    assert_eq!(dry["counts"]["issues"]["planned"], 2, "{dry}");
    assert!(core.tasks().is_empty(), "a dry run changes nothing");

    let first = core.call("import.csv", params.clone());
    assert_eq!(first["applied"]["errors"], json!([]), "{first}");
    assert_eq!(first["remaining"], 0);
    let crash = core.task("csv-dis-5");
    assert_eq!(crash["key"], "DIS-5", "{crash}");
    assert_eq!(crash["fields"]["external"], "csv:DIS-5");
    assert_eq!(crash["fields"]["priority"], "urgent");
    assert_eq!(core.task("csv-dis-6")["fields"]["parent"], "csv-dis-5");

    let again = core.call("import.csv", params);
    assert_eq!(again["applied"]["done"], 0, "{again}");
    assert_eq!(core.tasks().len(), 2);
}

#[test]
fn documents_come_over_as_a_tree_linked_to_their_tasks() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
        }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let linked = core
        .kernel
        .read(|c| super::super::store::one(c, &project.id, Provider::Linear))
        .unwrap()
        .unwrap();
    let fake = super::team::Team::new();

    // A dry run lists every document and writes nothing.
    let dry = super::dry_import(&board, &ctx, &project, &linked, &fake).unwrap();
    let listed: Vec<(&str, usize, bool)> = dry
        .documents
        .iter()
        .map(|d| (d.title.as_str(), d.depth, d.present))
        .collect();
    assert_eq!(
        listed,
        [
            ("Handbook", 0, false),
            ("FAQ", 1, false),
            ("Onboarding", 1, false),
            ("Day one", 2, false),
            ("Login design", 0, false),
            ("Why leave", 0, false),
        ]
    );
    assert_eq!(dry.counts["documents"].planned, 6);
    let docs = |core: &Core| core.call("doc.list", json!({ "project": "dis" }))["docs"].clone();
    assert_eq!(docs(&core), json!([]), "a dry run made docs");

    let done = core.apply(&core.plan(&[]));
    assert_eq!(done.errors, Vec::<String>::new());
    let tree = core.call("doc.tree", json!({ "project": "dis" }));
    let hand = &tree["docs"][0];
    assert_eq!(hand["doc"]["title"], "Handbook");
    assert_eq!(hand["children"][1]["doc"]["title"], "Onboarding");
    assert_eq!(
        hand["children"][1]["children"][0]["doc"]["title"],
        "Day one"
    );
    let why = &tree["docs"][2]["doc"];
    assert_eq!(why["title"], "Why leave");
    assert_eq!(
        why["links"][0]["target"],
        format!("task:{}", team().task_of("initiative-in-1"))
    );
    let day = core.call("doc.get", json!({ "project": "dis", "doc": "day-one" }));
    assert_eq!(day["text"], "Read the handbook.");
    assert_eq!(
        day["doc"]["unreviewed"], true,
        "Linear's words wait for a person"
    );

    // Again: every document is present and nothing is made twice.
    let again = super::dry_import(&board, &ctx, &project, &linked, &fake).unwrap();
    assert!(again.documents.iter().all(|d| d.present));
    assert_eq!(again.counts["documents"].planned, 0);
    assert_eq!(docs(&core).as_array().unwrap().len(), 6);
}

/// The recorded team with more states than a board starts with, `Duplicate`
/// of the type given, and an issue in each of [`IN`].
fn wide_team(duplicate: &str) -> super::team::Team {
    let states = [
        ("Backlog", "backlog"),
        ("Meeting", "backlog"),
        ("Todo", "unstarted"),
        ("In Progress", "started"),
        ("In Review", "started"),
        ("Blocked", "started"),
        ("Done", "completed"),
        ("Canceled", "canceled"),
        ("Duplicate", duplicate),
    ];
    let mut text = serde_json::to_string(&team()).unwrap();
    for id in IDS {
        // The sync sends only to ids Linear could have made.
        text = text.replace(&format!("\"{id}\""), &format!("\"{}\"", uuid(id)));
    }
    let mut export: Export = serde_json::from_str(&text).unwrap();
    export.states = states
        .iter()
        .zip(0u32..)
        .map(|((name, kind), i)| integrate::linear::export::State {
            name: (*name).into(),
            kind: (*kind).into(),
            position: f64::from(i),
            ..Default::default()
        })
        .collect();
    for (issue, state) in export.issues.iter_mut().zip(IN) {
        issue.state = state.into();
    }
    // Closing a duplicate here makes it canceled, whatever Linear calls it.
    let original = export.issues[3].id.clone();
    export.issues[0]
        .relations
        .push(integrate::linear::export::Relation {
            kind: "duplicate".into(),
            issue: original.clone(),
        });
    let team = super::team::Team::of(export.clone());
    *team.0.states.borrow_mut() = states
        .iter()
        .map(|(name, kind)| integrate::tracker::State {
            name: (*name).into(),
            kind: (*kind).into(),
        })
        .collect();
    for i in &export.issues {
        let mut issues = team.0.issues.borrow_mut();
        issues.get_mut(&i.id).unwrap().values.extend(
            [
                ("status", json!(i.state)),
                ("body", json!(i.description.trim_end())),
                ("priority", json!(i.priority)),
                ("estimate", json!(i.estimate)),
                ("dueDate", json!(i.due_date)),
                ("cycle", json!(i.cycle)),
                ("assignee", json!(i.assignee)),
                ("labels", json!(i.labels)),
            ]
            .map(|(field, value)| (field.to_owned(), value)),
        );
        if i.id == export.issues[0].id {
            let values = &mut issues.get_mut(&i.id).unwrap().values;
            values.insert("duplicateOf".into(), json!(original));
        }
    }
    team
}

/// The issues of the recorded team, and the state [`wide_team`] has each in.
const IDS: [&str; 4] = ["i-12", "i-40", "i-41", "i-50"];
const IN: [&str; 4] = ["Duplicate", "In Review", "Blocked", "Meeting"];

fn uuid(id: &str) -> String {
    format!("00000000-0000-4000-8000-0000000000{}", &id[2..])
}

/// Connect without naming the team's states, import, then sync once: Linear
/// is written to by neither. Says the import's errors and conflicts.
fn connected_and_silent(core: &Core, team: &super::team::Team) -> (Vec<String>, usize) {
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
        }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let linked = || {
        core.kernel
            .read(|c| super::store::one(c, &project.id, Provider::Linear))
            .unwrap()
            .unwrap()
    };
    let remote = Remote {
        tracker: team,
        workspace: Some(team),
        person: None,
    };
    let out = super::import(&board, &ctx, &project, &mut linked(), remote, team, None).unwrap();
    let next =
        super::super::run::pass_with(&board, &ctx, &project, &mut linked(), remote, false).unwrap();
    for (when, s) in [("import", &out.sync), ("next sync", &next)] {
        assert_eq!(s.errors, Vec::<String>::new(), "{when}");
        assert_eq!(s.pushed, 0, "{when}");
    }
    assert_eq!(*team.0.edits.borrow(), [], "nothing was written to Linear");
    for (issue, state) in team.1.as_ref().unwrap().issues.iter().zip(IN) {
        assert_eq!(team.0.value(&issue.id, "status"), state);
    }
    (out.applied.errors, out.sync.conflicts.len())
}

fn statuses(core: &Core) -> [Value; 4] {
    let tasks = core.tasks();
    IDS.map(|id| {
        let link = json!(format!("linear:{}", uuid(id)));
        let task = tasks.iter().find(|t| t["fields"]["external"] == link);
        task.unwrap()["fields"]["status"].clone()
    })
}

#[test]
fn an_import_sends_nothing_to_linear_and_keeps_every_state_by_name() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    let team = wide_team("canceled");
    assert_eq!(connected_and_silent(&core, &team), (Vec::new(), 0));
    assert_eq!(statuses(&core), IN);
    // A new connection knows nothing of what the last one synced.
    core.call(
        "integrate.disconnect",
        json!({ "project": "dis", "provider": "linear" }),
    );
    assert_eq!(connected_and_silent(&core, &team), (Vec::new(), 0));
    assert_eq!(statuses(&core), IN);
}

#[test]
fn a_board_that_refused_the_teams_states_still_sends_nothing_and_a_later_import_mends_it() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    // A type the board does not know: the statuses are refused, and tasks
    // land on the nearest built-in ones.
    let (errors, _) = connected_and_silent(&core, &wide_team("duplicate"));
    assert!(
        errors.iter().any(|e| e.contains("unknown type")),
        "{errors:?}"
    );
    core.call(
        "integrate.disconnect",
        json!({ "project": "dis", "provider": "linear" }),
    );
    let (errors, _) = connected_and_silent(&core, &wide_team("canceled"));
    assert!(
        !errors.iter().any(|e| e.starts_with("statuses")),
        "{errors:?}"
    );
    assert_eq!(statuses(&core), IN);
}

/// A board left behind while disconnected: a new connection links what is
/// there, then an import brings a relation and a comment to tasks it did
/// not make. Those writes are the import's, not a person's edits, so each
/// task, and the one the relation names, takes the state Linear has now.
#[test]
fn tasks_an_import_only_adds_to_take_linears_side() {
    let core = Core::new();
    core.call("sync.take", json!({ "project": "dis" }));
    let mut team = wide_team("canceled");
    connected_and_silent(&core, &team);
    core.call(
        "integrate.disconnect",
        json!({ "project": "dis", "provider": "linear" }),
    );
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
        }),
    );
    // Meanwhile, in Linear: two issues were related, and both are done.
    let (one, other) = (uuid("i-40"), uuid("i-50"));
    let export = team.1.as_mut().unwrap();
    for (id, to) in [(&one, &other), (&other, &one)] {
        let issue = export.issues.iter_mut().find(|i| i.id == *id).unwrap();
        issue.state = "Done".into();
        if *id == one {
            issue.relations.push(integrate::linear::export::Relation {
                kind: "related".into(),
                issue: to.clone(),
            });
        }
        let mut issues = team.0.issues.borrow_mut();
        let values = &mut issues.get_mut(id).unwrap().values;
        values.insert("status".into(), json!("Done"));
        values.insert("relatedTo".into(), json!([to]));
    }
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let linked = || {
        core.kernel
            .read(|c| super::store::one(c, &project.id, Provider::Linear))
            .unwrap()
            .unwrap()
    };
    let remote = Remote {
        tracker: &team,
        workspace: Some(&team),
        person: None,
    };
    let first =
        super::super::run::pass_with(&board, &ctx, &project, &mut linked(), remote, false).unwrap();
    assert!(first.baseline);
    let out = super::import(&board, &ctx, &project, &mut linked(), remote, &team, None).unwrap();
    assert!(out.applied.done > 0, "the relation was brought over");
    assert_eq!(out.sync.pushed, 0);
    assert_eq!(out.sync.conflicts, []);
    assert_eq!(*team.0.edits.borrow(), [], "nothing was written to Linear");
    let [_, a, _, b] = statuses(&core);
    assert_eq!([a, b], ["Done", "Done"]);
}
