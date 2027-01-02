use super::*;

fn call<'a>(tool: &'a str, input: &'a Value, stage: Stage) -> Call<'a> {
    Call {
        tool,
        input,
        stage,
        phase: Phase::Work,
        mode: Mode::Manual,
        worktree: Path::new("/w/r-1"),
        scratchpad: None,
        cwd: None,
        claude_config: None,
        approved: &[],
        rung: 1,
    }
}

#[test]
fn paths_resolve_inside_the_worktree_only() {
    let root = Path::new("/w/r-1");
    assert_eq!(relative(root, "src/a.rs").as_deref(), Some("src/a.rs"));
    assert_eq!(
        relative(root, "/w/r-1/src/../b.rs").as_deref(),
        Some("b.rs")
    );
    assert_eq!(relative(root, "../r-2/x"), None);
    assert_eq!(relative(root, "/etc/passwd"), None);
}

#[test]
fn a_write_anywhere_in_the_worktree_is_never_held() {
    let inside = json!({ "file_path": "/w/r-1/README.md", "content": "" });
    assert_eq!(decide(&call("Write", &inside, Stage::Hook)), Decision::Pass);
    let mut asked = call("Write", &inside, Stage::Approval);
    asked.mode = Mode::AcceptEdits;
    assert_eq!(decide(&asked), Decision::Allow);
    assert_eq!(
        written("Write", &inside, Path::new("/w/r-1")),
        vec!["README.md".to_owned()]
    );
    assert_eq!(
        written("Bash", &json!({ "command": "ls" }), Path::new("/w/r-1")),
        Vec::<String>::new()
    );
    let away = json!({ "file_path": "/etc/hosts", "content": "" });
    assert!(matches!(
        decide(&call("Write", &away, Stage::Hook)),
        Decision::Gate {
            kind: GateKind::Scope,
            ..
        }
    ));
}

#[test]
fn a_codex_file_change_in_a_worktree_behind_a_symlink_is_inside() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("private/tmp/worktrees/r-1")).unwrap();
    terminals::platform::symlink(tmp.path().join("private/tmp"), tmp.path().join("tmp")).unwrap();
    let root = tmp.path().join("private/tmp/worktrees/r-1");
    let named = tmp.path().join("tmp/worktrees/r-1/HELLO2.md");
    let input = json!({ "paths": [named.to_str().unwrap()] });
    let mut c = call("codex.fileChange", &input, Stage::Hook);
    c.worktree = &root;
    assert_eq!(decide(&c), Decision::Pass, "not gated as outside");
    assert_eq!(written(c.tool, &input, &root), vec!["HELLO2.md".to_owned()]);
    let escape = tmp.path().join("tmp/worktrees/r-1/../r-2/x");
    let away = json!({ "paths": [escape.to_str().unwrap()] });
    c.input = &away;
    assert!(matches!(
        decide(&c),
        Decision::Gate {
            kind: GateKind::Scope,
            ..
        }
    ));
}

#[test]
fn its_own_scratchpad_is_written_without_asking_anywhere_else_asks() {
    let tmp = tempfile::tempdir().unwrap();
    let pad = tmp
        .path()
        .join("claude")
        .join("s")
        .join("1")
        .join("scratchpad");
    let other = tmp
        .path()
        .join("claude")
        .join("s")
        .join("2")
        .join("scratchpad");
    let at = |p: &Path| p.to_str().unwrap().to_owned();
    let notes = at(&pad.join("notes.md"));
    let input = json!({ "file_path": notes, "content": "" });
    for stage in [Stage::Hook, Stage::Approval] {
        let mut c = call("Write", &input, stage);
        c.scratchpad = Some(&pad);
        assert_eq!(decide(&c), Decision::Allow);
        // Without the folder Claude Code reported, it is outside.
        c.scratchpad = None;
        assert!(matches!(
            decide(&c),
            Decision::Gate {
                kind: GateKind::Scope,
                ..
            }
        ));
    }
    let both = json!({ "paths": [notes, at(&other.join("x"))] });
    let mut c = call("codex.fileChange", &both, Stage::Hook);
    c.scratchpad = Some(&pad);
    assert!(matches!(
        decide(&c),
        Decision::Gate {
            kind: GateKind::Scope,
            ..
        }
    ));
}

#[test]
fn the_floor_holds_at_every_mode_and_rung() {
    let push = json!({ "command": "git push --force" });
    let mut c = call("Bash", &push, Stage::Hook);
    c.mode = Mode::BypassPermissions;
    c.rung = 4;
    assert!(matches!(
        decide(&c),
        Decision::Gate {
            kind: GateKind::ToolApproval,
            ..
        }
    ));
}

#[test]
fn modes_and_rungs_decide_what_was_asked() {
    let ls = json!({ "command": "ls" });
    assert!(matches!(
        decide(&call("Bash", &ls, Stage::Approval)),
        Decision::Gate { .. }
    ));
    assert_eq!(decide(&call("Bash", &ls, Stage::Hook)), Decision::Pass);
    let mut c = call("Bash", &ls, Stage::Approval);
    c.approved = &[];
    c.rung = 3;
    assert_eq!(decide(&c), Decision::Allow);
    let mut r = call("Write", &ls, Stage::Hook);
    r.phase = Phase::Review;
    assert!(matches!(decide(&r), Decision::Deny(_)));
}

#[test]
fn auto_mode_lets_a_run_tidy_its_own_worktree_and_asks_about_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("r-1");
    std::fs::create_dir_all(&root).unwrap();
    let mine = json!({ "command": "rm -f node_modules; git status --short" });
    let away = json!({ "command": "rm -f ../r-2/x" });
    let freed = json!({ "command": "rm -f x", "dangerouslyDisableSandbox": true });
    let asked = |input: &Value, mode: Mode, cwd: Option<&Path>| {
        let mut c = call("Bash", input, Stage::Approval);
        c.worktree = &root;
        c.mode = mode;
        c.cwd = cwd;
        decide(&c)
    };
    assert_eq!(asked(&mine, Mode::Auto, Some(&root)), Decision::Allow);
    let mut codex = call("codex.commandExecution", &mine, Stage::Approval);
    (codex.worktree, codex.mode, codex.cwd) = (&root, Mode::Auto, Some(root.as_path()));
    assert!(matches!(decide(&codex), Decision::Gate { .. }));
    for (input, mode, cwd) in [
        (&away, Mode::Auto, Some(root.as_path())),
        (&freed, Mode::Auto, Some(root.as_path())),
        (&mine, Mode::Manual, Some(root.as_path())),
        (&mine, Mode::AcceptEdits, Some(root.as_path())),
        (&mine, Mode::Auto, None),
    ] {
        assert!(
            matches!(asked(input, mode, cwd), Decision::Gate { .. }),
            "{input} {mode:?} {cwd:?}"
        );
    }
}
