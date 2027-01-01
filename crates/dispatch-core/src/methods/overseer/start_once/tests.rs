use super::*;

fn start(context: Option<&str>) -> ActParams {
    ActParams {
        context: context.map(str::to_owned),
        ..ActParams::of(KIND, "p-1")
    }
}

#[test]
fn a_start_is_the_same_until_what_runs_differs() {
    let asked = start(Some("Keep the old API."));
    let with = |f: &dyn Fn(&mut ActParams)| {
        let mut p = asked.clone();
        f(&mut p);
        p
    };
    assert!(same(&asked, &with(&|p| p.agent = Some("claude".into()))));
    assert!(same(&asked, &with(&|p| p.why = Some("again".into()))));
    assert!(same(&start(None), &start(Some("  "))));
    for changed in [
        with(&|p| p.agent = Some("codex".into())),
        with(&|p| p.model = Some("haiku".into())),
        with(&|p| p.on = Some("box".into())),
        with(&|p| p.context = Some("Drop it.".into())),
        with(&|p| p.context = None),
    ] {
        assert!(!same(&asked, &changed), "{changed:?}");
    }
}

#[test]
fn what_piled_up_is_left_with_the_newest_wording_for_each_task() {
    let (a, b) = (start(Some("a")), start(Some("b")));
    let on = |t: &str| ("p-1".to_owned(), t.to_owned());
    let starts = [
        (on("t-1"), &a),
        (on("t-1"), &a),
        (on("t-2"), &a),
        (on("t-1"), &b),
        (on("t-1"), &b),
        (on("t-1"), &a),
    ];
    assert_eq!(
        extra(&starts),
        [(1, REPEAT), (0, REPLACED), (4, REPEAT), (3, REPLACED)]
    );
    // The same task id in another project is another task.
    let apart = [(on("t-1"), &a), (("p-2".to_owned(), "t-1".to_owned()), &a)];
    assert_eq!(extra(&apart), []);
}
