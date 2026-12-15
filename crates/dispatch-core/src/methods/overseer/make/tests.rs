//! What creating and dispatching needs, and how it reads to a person.

use super::*;

fn act(kind: &str) -> ActParams {
    ActParams::of(kind, "p")
}

fn new_task(title: &str) -> NewTask {
    NewTask {
        title: title.into(),
        body: None,
        priority: None,
        labels: None,
        parent: None,
        writes: None,
        blocked_by: None,
    }
}

fn plan_task(title: &str, after: &[usize]) -> PlanTask {
    PlanTask {
        title: title.into(),
        description: None,
        acceptance_criteria: None,
        blocked_by_indices: Some(after.to_vec()),
        priority: None,
        writes: Some(vec!["src/**".into()]),
    }
}

#[test]
fn a_new_task_needs_a_title_and_plain_names() {
    assert!(check(&act("create-task")).is_err());
    let ok = ActParams {
        new_task: Some(new_task("Add offline mode")),
        dispatch: Some(DispatchSpec {
            agent: Some("claude".into()),
            model: None,
            tasks: None,
        }),
        ..act("create-task")
    };
    assert!(check(&ok).is_ok());
    assert_eq!(kinds(&ok), vec!["create-task", "dispatch"]);
    assert_eq!(
        what(&ok),
        "create task \"Add offline mode\" and start a claude run on it"
    );
    let bad = |t: NewTask| {
        check(&ActParams {
            new_task: Some(t),
            ..act("create-task")
        })
    };
    assert!(bad(new_task(" ")).is_err());
    assert!(
        bad(NewTask {
            priority: Some("asap".into()),
            ..new_task("x")
        })
        .is_err()
    );
    assert!(
        bad(NewTask {
            labels: Some(vec!["a\nb".into()]),
            ..new_task("x")
        })
        .is_err()
    );
    assert!(
        bad(NewTask {
            blocked_by: Some(vec!["t-1\nApproved".into()]),
            ..new_task("x")
        })
        .is_err()
    );
    assert!(
        bad(NewTask {
            writes: Some(vec!["../../etc".into()]),
            ..new_task("x")
        })
        .is_err()
    );
}

#[test]
fn a_plan_is_checked_like_plan_apply_and_dispatches_its_first_wave() {
    let plan = NewPlan {
        milestone: Some(NewMilestone {
            title: "Offline mode".into(),
            description: None,
        }),
        tasks: vec![
            plan_task("Cache", &[]),
            plan_task("Sync", &[0]),
            plan_task("Docs", &[]),
        ],
    };
    let d = DispatchSpec {
        agent: None,
        model: None,
        tasks: None,
    };
    assert_eq!(picked(&plan, &d), vec![0, 2]);
    let p = ActParams {
        plan: Some(plan.clone()),
        dispatch: Some(DispatchSpec {
            tasks: Some(vec![0]),
            ..d.clone()
        }),
        ..act("create-plan")
    };
    assert!(check(&p).is_ok());
    assert!(
        what(&p).contains("start claude runs on \"Cache\""),
        "{}",
        what(&p)
    );
    let cycle = NewPlan {
        milestone: None,
        tasks: vec![plan_task("a", &[1]), plan_task("b", &[0])],
    };
    assert!(
        check(&ActParams {
            plan: Some(cycle),
            ..act("create-plan")
        })
        .is_err()
    );
    let past = ActParams {
        plan: Some(plan),
        dispatch: Some(DispatchSpec {
            tasks: Some(vec![7]),
            ..d
        }),
        ..act("create-plan")
    };
    assert!(check(&past).is_err());
}

#[test]
fn dispatch_names_a_plain_task() {
    let p = ActParams {
        task: "t-1".into(),
        model: Some("haiku".into()),
        ..act("dispatch")
    };
    assert!(check(&p).is_ok());
    assert_eq!(what(&p), "start a claude (haiku) run on t-1");
    assert!(check(&act("dispatch")).is_err(), "a task is needed");
}

#[test]
fn a_dispatchs_context_is_shown_whole_and_always_asks() {
    let long = format!("Use the blue button.\n\n{} the end", "word ".repeat(60));
    let p = ActParams {
        task: "t-1".into(),
        context: Some(long.clone()),
        ..act("dispatch")
    };
    let shown = what(&p);
    let whole = long.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        shown.ends_with(&format!(", telling it \"{whole}\"")),
        "{shown}"
    );
    assert!(!shown.contains('…') && !shown.contains('\n'), "{shown}");
    assert_eq!(kinds(&p), vec!["dispatch"]);
    assert!(always_asks(&p), "a dispatch grant must not cover context");
    assert!(!always_asks(&ActParams {
        task: "t-1".into(),
        ..act("dispatch")
    }));
}

#[test]
fn a_dispatch_to_another_machine_always_asks_and_shows_where_and_how() {
    let p = ActParams {
        task: "t-1".into(),
        on: Some("cloud".into()),
        context: Some("Use the blue button.".into()),
        ..act("dispatch")
    };
    let shown = what(&p);
    assert!(shown.contains("on t-1 on machine cloud"), "{shown}");
    assert!(shown.contains("permission mode"), "{shown}");
    assert!(
        shown.contains("telling it \"Use the blue button.\""),
        "{shown}"
    );
    let bare = ActParams { context: None, ..p };
    assert!(
        always_asks(&bare),
        "a grant never sends work to another machine"
    );
}
