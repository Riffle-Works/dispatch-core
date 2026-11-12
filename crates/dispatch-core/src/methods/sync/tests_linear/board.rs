//! The person's edits, export, import, labels, watches and docs, through
//! the board.

use super::*;

#[test]
fn the_operators_board_edits_go_to_linear_as_them_and_the_syncs_do_not() {
    let core = Core::new();
    let linear = fake();
    assert!(core.pass(&linear, Some("wyat")).baseline);
    let id = core.create("Ship it");
    let s = core.pass(&linear, Some("wyat"));
    assert_eq!((s.created_remote, s.as_person), (1, 1), "{s:?}");
    let issue = core.issue_of(&id);
    assert_eq!(linear.editor(&issue, "title").as_deref(), Some("wyat"));

    Core::later(&linear);
    linear.edit(&issue, "priority", json!(2));
    core.pass(&linear, Some("wyat"));
    assert_eq!(core.field(&id, "priority"), "high", "pulled by the sync");
    std::thread::sleep(std::time::Duration::from_millis(5));
    let before = linear.edits.borrow().len();
    core.call(
        "task.set",
        json!({ "project": "p", "id": id, "status": "working" }),
    );
    let s = core.pass(&linear, Some("wyat"));
    assert_eq!((s.pushed, s.as_person), (1, 1), "{s:?}");
    assert_eq!(linear.editor(&issue, "status").as_deref(), Some("wyat"));
    assert_eq!(linear.value(&issue, "status"), "In Progress");
    assert!(
        linear
            .edits
            .borrow()
            .iter()
            .skip(before)
            .all(|(_, f, w)| f != "priority" || w != "wyat"),
        "a value the sync pulled is never sent back as the person"
    );
}

#[test]
fn an_export_through_the_board_sends_what_was_asked_up_to_the_room() {
    let core = Core::new();
    let linear = fake();
    for n in 0..249 {
        linear.open(serde_json::from_value(json!({ "title": format!("x{n}") })).unwrap());
    }
    let ids: Vec<String> = ["A", "B", "C"].iter().map(|t| core.create(t)).collect();
    assert!(core.pass(&linear, None).baseline, "linking sends nothing");
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "p").unwrap();
    let remote = Remote {
        tracker: &linear,
        workspace: Some(&linear),
        person: None,
    };
    let mut params = ExportParams {
        project: "p".into(),
        ids: Some(vec![ids[0].clone(), ids[1].clone()]),
        scope: Scope::Open,
        limit: None,
        dry_run: true,
    };
    let dry = export_with(
        &board,
        &ctx,
        &project,
        &mut core.linked(),
        remote,
        &linear,
        &params,
    )
    .unwrap();
    assert_eq!(dry.plan.issues, vec![ids[0].clone()]);
    assert_eq!(dry.plan.left[0].reason, "atCapacity");
    assert_eq!(linear.issues.borrow().len(), 249, "a dry run sends nothing");
    params.dry_run = false;
    let done = export_with(
        &board,
        &ctx,
        &project,
        &mut core.linked(),
        remote,
        &linear,
        &params,
    )
    .unwrap();
    assert_eq!(done.summary.unwrap().created_remote, 1);
    assert!(core.field(&ids[0], "external").is_string());
    assert!(core.field(&ids[1], "external").is_null(), "left at the cap");
    assert!(core.field(&ids[2], "external").is_null(), "not asked");
    let cov = coverage_of(&board, &ctx, &project, &core.linked()).unwrap();
    assert_eq!((cov.total, cov.linked, cov.not_linked), (3, 1, 2));
    assert!(
        cov.unlinked.iter().all(|l| l.reason == "heldBack"),
        "{cov:?}"
    );
}

#[test]
fn an_import_through_the_board_makes_tasks_and_projects_once() {
    let core = Core::new();
    let linear = fake();
    let pid = linear.open_container(ContainerKind::Project, "Launch", None);
    linear.open(
        serde_json::from_value(json!({
            "title": "In Launch", "status": "Todo",
            "container": { "project": pid, "milestone": null }
        }))
        .unwrap(),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "p").unwrap();
    let remote = Remote {
        tracker: &linear,
        workspace: Some(&linear),
        person: None,
    };
    let s = import_with(&board, &ctx, &project, &mut core.linked(), remote).unwrap();
    assert_eq!(
        (
            s.created_local,
            s.containers.as_ref().unwrap().created_local
        ),
        (1, 1),
        "{s:?}"
    );
    let list = core.call("task.list", json!({ "project": "p", "all": true }));
    let tasks = list["tasks"].as_array().unwrap();
    let launch = tasks
        .iter()
        .find(|t| t["fields"]["title"] == "Launch")
        .unwrap();
    let child = tasks
        .iter()
        .find(|t| t["fields"]["title"] == "In Launch")
        .unwrap();
    assert_eq!(launch["fields"]["kind"], "project");
    assert_eq!(child["fields"]["parent"], launch["id"]);
    let again = import_with(&board, &ctx, &project, &mut core.linked(), remote).unwrap();
    assert_eq!(
        (again.created_local, again.containers.unwrap().created_local),
        (0, 0)
    );
    let count = core.call("task.list", json!({ "project": "p", "all": true }))["tasks"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(count, 2);
}

#[test]
fn a_label_is_made_in_linear_and_a_watcher_hears_of_a_change() {
    let core = Core::new();
    let linear = fake();
    core.pass(&linear, None);
    let made = core.call(
        "task.create",
        json!({ "project": "p", "title": "Tag me", "status": "ready", "labels": ["infra"] }),
    );
    let id = made["task"]["id"].as_str().unwrap().to_owned();
    let s = core.pass(&linear, None);
    assert_eq!(s.created_labels, vec!["infra".to_owned()], "{s:?}");
    let issue = core.issue_of(&id);
    let project = Board::project(&core.ctx(), "p").unwrap();
    let key = linear.issues.borrow()[&issue].key.clone();
    let board = core.board();
    let refused =
        super::super::watch::watch_with(&board, &core.ctx(), &project, &linear, &key, false);
    assert!(refused.is_err(), "the operator does not watch");
    let joined = core.call(
        "session.join",
        json!({ "client": "claude-code", "key": "k-1", "cwd": core.folder.path() }),
    );
    let sid = joined["session"]["id"].as_str().unwrap().to_owned();
    let n: i64 = core
        .kernel
        .read(|c| Ok(c.query_row("SELECT n FROM sessions WHERE id = ?1", [&sid], |r| r.get(0))?))
        .unwrap();
    let agent = Ctx {
        caller: Caller::session(Transport::InProcess, n),
        kernel: &core.kernel,
        stream: None,
    };
    assert!(
        super::super::watch::watch_with(&board, &agent, &project, &linear, &key, false).unwrap()
    );
    Core::later(&linear);
    linear.edit(&issue, "labels", json!(["infra", "urgent"]));
    let s = core.pass(&linear, None);
    assert_eq!(s.changed, vec![issue.clone()], "{s:?}");
    assert_eq!(core.field(&id, "labels"), json!(["infra", "urgent"]));
    let inbox = core.call(
        "message.inbox",
        json!({ "recipient": joined["session"]["address"] }),
    );
    let text = inbox.to_string();
    assert!(
        text.contains(&format!("Linear issue {key} changed")),
        "{text}"
    );
}

#[test]
fn a_doc_is_shared_to_linear_once_on_its_tasks_issue() {
    let core = Core::new();
    let linear = fake();
    core.pass(&linear, None);
    let id = core.create("Has a spec");
    core.pass(&linear, None);
    let issue = core.issue_of(&id);
    core.call(
        "doc.create",
        json!({ "project": "p", "title": "The spec", "body": "# The spec\n\nWhy.\n", "slug": "the-spec" }),
    );
    core.call(
        "doc.link",
        json!({ "project": "p", "doc": "the-spec", "target": format!("task:{id}") }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "p").unwrap();
    let share = crate::methods::doc::share::share_with;
    let shared = share(&board, &ctx, &project, &linear, "the-spec").unwrap();
    assert_eq!(shared.task, id);
    {
        let docs = linear.documents.borrow();
        assert_eq!(docs.len(), 1);
        assert_eq!(
            (docs[0].1.as_str(), docs[0].3.clone()),
            ("The spec", DocTarget::Issue(issue))
        );
        assert!(docs[0].2.contains("Why."));
    }
    let again = share(&board, &ctx, &project, &linear, "the-spec");
    assert!(again.unwrap_err().message.contains("already in Linear"));
    assert_eq!(
        linear.documents.borrow().len(),
        1,
        "one document, however often it is asked"
    );
}
