//! A tree exported through the real board keeps its shape on Linear: a
//! sub-issue under its parent, blockers and related issues as relations,
//! an issue in its milestone, and the built-in statuses by type.

use integrate::tracker::State;

use super::*;

fn make(core: &Core, fields: &Value) -> String {
    let mut params = json!({ "project": "p" });
    params
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    core.call("task.create", params)["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn an_exported_tree_keeps_its_structure_and_statuses_on_linear() {
    let core = Core::new();
    let linear = fake();
    *linear.states.borrow_mut() = [
        ("Backlog", "backlog"),
        ("Todo", "unstarted"),
        ("In Progress", "started"),
        ("Done", "completed"),
    ]
    .map(|(name, kind)| State {
        name: name.into(),
        kind: kind.into(),
    })
    .to_vec();
    assert!(core.pass(&linear, None).baseline);
    let project = make(&core, &json!({ "title": "Sync test", "kind": "project" }));
    let milestone = make(
        &core,
        &json!({ "title": "Pairing", "kind": "milestone", "parent": project }),
    );
    let parent = make(
        &core,
        &json!({ "title": "Pairing flow", "parent": milestone }),
    );
    let spec = make(
        &core,
        &json!({ "title": "Pairing flow: Spec", "parent": parent, "status": "draft" }),
    );
    let build = make(
        &core,
        &json!({ "title": "Pairing flow: Build", "parent": parent, "blockedBy": [spec], "status": "ready" }),
    );
    let (ctx, board) = (core.ctx(), core.board());
    let p = Board::project(&ctx, "p").unwrap();
    let remote = Remote {
        tracker: &linear,
        workspace: Some(&linear),
        person: None,
    };
    let params = ExportParams {
        project: "p".into(),
        ids: None,
        scope: Scope::Open,
        limit: None,
        dry_run: false,
    };
    let done = export_with(
        &board,
        &ctx,
        &p,
        &mut core.linked(),
        remote,
        &linear,
        &params,
    )
    .unwrap();
    let summary = done.summary.unwrap();
    assert!(summary.unmapped.is_empty(), "{:?}", summary.unmapped);
    assert_eq!(summary.created_remote, 3, "{summary:?}");

    let issue = |t: &str| core.issue_of(t);
    let place = json!({
        "project": core.field(&project, "external").as_str().unwrap().split_once(':').unwrap().1,
        "milestone": core.field(&milestone, "external").as_str().unwrap().split_once(':').unwrap().1,
    });
    assert_eq!(linear.value(&issue(&parent), "container"), place);
    assert_eq!(linear.value(&issue(&spec), "parent"), json!(issue(&parent)));
    assert_eq!(linear.value(&issue(&spec), "status"), "Backlog");
    assert_eq!(
        linear.value(&issue(&build), "blockedBy"),
        json!([issue(&spec)])
    );
    assert_eq!(linear.value(&issue(&build), "status"), "Todo");

    // A relation made in Linear comes back to both tasks.
    Core::later(&linear);
    linear.edit(&issue(&build), "relatedTo", json!([issue(&parent)]));
    core.pass(&linear, None);
    assert_eq!(core.field(&build, "relatedTo"), json!([parent]));
    assert_eq!(core.field(&parent, "relatedTo"), json!([build]));
    let again = core.pass(&linear, None);
    assert_eq!((again.pulled, again.pushed), (0, 0), "settled: {again:?}");
}
