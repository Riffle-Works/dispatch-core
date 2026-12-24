use std::path::{Path, PathBuf};

use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::ErrorKind;
use kernel::{CoreInfo, Kernel};
use serde_json::{Value, json};

fn kernel() -> Kernel {
    let info = CoreInfo {
        name: "t".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Kernel::in_memory(info, super::super::table(), EventConfig::default()).unwrap()
}

/// A scratch folder with `files` written into it (folders made as needed).
fn folder(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("scripts-")
        .tempdir()
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    for (file, text) in files {
        write(&root, file, text);
    }
    (dir, root)
}

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// `project.scripts` for `root`, added as a project, by its name.
fn scripts(root: &Path) -> Vec<Value> {
    let k = kernel();
    let added = k
        .call(
            Caller::new(Transport::InProcess),
            "project.add",
            json!({ "path": root }),
        )
        .unwrap();
    let got = k
        .call(
            Caller::new(Transport::InProcess),
            "project.scripts",
            json!({ "project": added["name"] }),
        )
        .unwrap();
    assert_eq!(got["path"], root.to_str().unwrap());
    got["scripts"].as_array().unwrap().clone()
}

/// Each entry as `source file: command (cwd relative to root)`.
/// `word` as this system's shell takes it.
fn quoted(word: &str) -> String {
    super::parse::shell_word(word, crate::platform::SHELL).unwrap()
}

/// The program at `file` as this system's shell runs it from the project.
fn local(file: &str) -> String {
    super::parse::local_program(file, crate::platform::SHELL).unwrap()
}

fn lines(root: &Path, got: &[Value]) -> Vec<String> {
    got.iter()
        .map(|s| {
            let cwd = Path::new(s["cwd"].as_str().unwrap());
            // Shown with `/` on every system; the entry itself keeps the
            // system's own path.
            let cwd = cwd
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            format!(
                "{} {}: {} ({cwd})",
                s["source"].as_str().unwrap(),
                s["file"].as_str().unwrap(),
                s["command"].as_str().unwrap(),
            )
        })
        .collect()
}

#[test]
fn package_scripts_run_with_the_manager_their_lockfile_names() {
    for (lock, program) in [
        ("pnpm-lock.yaml", "pnpm"),
        ("bun.lockb", "bun"),
        ("bun.lock", "bun"),
        ("yarn.lock", "yarn"),
        ("package-lock.json", "npm"),
    ] {
        let (_dir, root) = folder(&[
            (
                "package.json",
                r#"{"scripts": {"dev": "vite", "build:prod": "vite build"}}"#,
            ),
            (lock, ""),
        ]);
        let got = scripts(&root);
        assert_eq!(
            lines(&root, &got),
            [
                format!("package package.json: {program} run dev ()"),
                format!("package package.json: {program} run build:prod ()"),
            ],
            "{lock}"
        );
        assert_eq!(got[0]["name"], "dev");
        assert_eq!(got[0]["body"], "vite");
    }
}

#[test]
fn without_a_lockfile_the_package_manager_field_or_npm_runs_scripts() {
    let (_dir, root) = folder(&[(
        "package.json",
        r#"{"packageManager": "pnpm@9.1.0", "scripts": {"dev": "vite"}}"#,
    )]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        ["package package.json: pnpm run dev ()"]
    );
    let (_dir, root) = folder(&[("package.json", r#"{"scripts": {"my script": "x"}}"#)]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        [format!(
            "package package.json: npm run {} ()",
            quoted("my script")
        )]
    );
}

#[test]
fn justfile_recipes_run_with_just() {
    let (_dir, root) = folder(&[(
        "justfile",
        "check:\n    cargo test\n_hidden:\n    true\ngenerate out='x': check\n    true\n",
    )]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        [
            "just justfile: just check ()",
            "just justfile: just generate ()"
        ]
    );
}

#[test]
fn makefile_targets_run_with_make() {
    let (_dir, root) = folder(&[(
        "Makefile",
        ".PHONY: build\nbuild: out/a.o\n\tcc\nout/a.o:\n\tcc\nclean:\n\trm -rf out\n",
    )]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        [
            "make Makefile: make build ()",
            "make Makefile: make clean ()"
        ]
    );
}

#[test]
fn mise_tasks_come_from_its_config_and_its_task_folder() {
    let (_dir, root) = folder(&[
        ("mise.toml", "[tasks.build]\nrun = \"cargo build\"\n"),
        ("mise-tasks/release", "#!/bin/sh\n"),
        ("mise-tasks/notes.txt", "not a task"),
    ]);
    crate::platform::make_executable(&root.join("mise-tasks/release")).unwrap();
    let got = scripts(&root);
    // A task file is one this system runs: on Windows, by its extension.
    let mut want = vec!["mise mise.toml: mise run build ()"];
    if crate::platform::is_executable(&root.join("mise-tasks/release")) {
        want.push("mise mise-tasks/release: mise run release ()");
    }
    assert_eq!(lines(&root, &got), want);
    assert_eq!(got[0]["body"], "cargo build");
}

#[test]
fn moon_tasks_run_with_moon() {
    let (_dir, root) = folder(&[("moon.yml", "tasks:\n  build:\n    command: 'vite build'\n")]);
    let got = scripts(&root);
    assert_eq!(lines(&root, &got), ["moon moon.yml: moon run build ()"]);
    assert_eq!(got[0]["body"], "vite build");
}

#[test]
fn executable_files_in_scripts_and_bin_run_by_their_path() {
    let (_dir, root) = folder(&[
        ("scripts/deploy.cmd", "echo"),
        ("scripts/notes.md", "not run"),
        ("scripts/.hidden.cmd", "echo"),
        ("bin/serve.cmd", "echo"),
    ]);
    for file in ["scripts/deploy.cmd", "scripts/.hidden.cmd", "bin/serve.cmd"] {
        crate::platform::make_executable(&root.join(file)).unwrap();
    }
    let got = scripts(&root);
    assert_eq!(
        lines(&root, &got),
        [
            format!(
                "file scripts/deploy.cmd: {} ()",
                local("scripts/deploy.cmd")
            ),
            format!("file bin/serve.cmd: {} ()", local("bin/serve.cmd")),
        ]
    );
    assert_eq!(got[0]["name"], "deploy.cmd");
    assert!(got[0].get("body").is_none());
}

#[test]
fn workspace_members_list_their_own_scripts_with_the_root_lockfile() {
    let (_dir, root) = folder(&[
        ("pnpm-workspace.yaml", "packages: ['apps/*']\n"),
        ("pnpm-lock.yaml", ""),
        ("package.json", r#"{"scripts": {"lint": "eslint ."}}"#),
        ("apps/web/package.json", r#"{"scripts": {"dev": "vite"}}"#),
        ("apps/web/justfile", "deploy:\n    true\n"),
        (
            "apps/api/package.json",
            r#"{"scripts": {"start": "node ."}}"#,
        ),
    ]);
    std::fs::create_dir(root.join(".git")).unwrap();
    assert_eq!(
        lines(&root, &scripts(&root)),
        [
            "package package.json: pnpm run lint ()",
            "package apps/api/package.json: pnpm run start (apps/api)",
            "package apps/web/package.json: pnpm run dev (apps/web)",
            "just apps/web/justfile: just deploy (apps/web)",
        ]
    );
}

#[test]
fn a_subfolder_project_lists_its_own_scripts_with_its_repo_lockfile() {
    let (_dir, repo) = folder(&[
        ("bun.lock", ""),
        ("package.json", r#"{"scripts": {"top": "x"}}"#),
        ("apps/web/package.json", r#"{"scripts": {"dev": "vite"}}"#),
    ]);
    std::fs::create_dir(repo.join(".git")).unwrap();
    let web = repo.join("apps/web");
    assert_eq!(
        lines(&web, &scripts(&web)),
        ["package package.json: bun run dev ()"]
    );
}

#[test]
fn a_lockfile_above_the_repo_is_not_used() {
    let (_dir, outer) = folder(&[
        ("yarn.lock", ""),
        ("inner/package.json", r#"{"scripts": {"dev": "vite"}}"#),
    ]);
    std::fs::create_dir(outer.join("inner/.git")).unwrap();
    let inner = outer.join("inner");
    assert_eq!(
        lines(&inner, &scripts(&inner)),
        ["package package.json: npm run dev ()"]
    );
}

#[test]
fn an_empty_folder_has_no_scripts_and_an_unknown_project_is_not_found() {
    let (_dir, root) = folder(&[]);
    assert_eq!(scripts(&root), Vec::<Value>::new());
    let err = kernel()
        .call(
            Caller::new(Transport::InProcess),
            "project.scripts",
            json!({ "project": "nope" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotFound);
}

#[test]
fn a_workspace_pattern_out_of_the_project_lists_nothing_from_there() {
    let (_dir, base) = folder(&[
        ("outside/justfile", "steal:\n    true\n"),
        ("repo/apps/web/justfile", "dev:\n    true\n"),
    ]);
    let root = base.join("repo");
    let absolute = base.join("outside").to_string_lossy().replace('\\', "/");
    write(
        &root,
        "package.json",
        &format!(r#"{{"workspaces": ["../outside", "{absolute}", "apps/*"]}}"#),
    );
    assert_eq!(
        lines(&root, &scripts(&root)),
        ["just apps/web/justfile: just dev (apps/web)"]
    );
}

#[test]
fn a_name_the_shell_cannot_take_safely_is_quoted_or_left_out() {
    let (_dir, root) = folder(&[("package.json", r#"{"scripts": {"ok": "x", "a&b": "x"}}"#)]);
    let expected: &[&str] = match crate::platform::SHELL {
        crate::platform::Shell::Posix => &[
            "package package.json: npm run ok ()",
            "package package.json: npm run 'a&b' ()",
        ],
        crate::platform::Shell::Cmd => &["package package.json: npm run ok ()"],
    };
    assert_eq!(lines(&root, &scripts(&root)), expected);
}

#[test]
fn a_name_with_a_control_character_is_left_out() {
    // Newline, CR, ESC, a C0 control, DEL and a C1 control (CSI): the app
    // types an entry's command into a terminal, where each of these acts.
    let (_dir, root) = folder(&[
        (
            "package.json",
            r#"{"scripts": {"ok": "x", "a\nb": "x", "c\rd": "x", "e\u001bf": "x",
                "g\u0007h": "x", "i\u007fj": "x", "k\u009bl": "x"}}"#,
        ),
        (
            "mise.toml",
            "[tasks.fine]\nrun = \"x\"\n[tasks.\"m\\u001bn\"]\nrun = \"x\"\n",
        ),
    ]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        [
            "package package.json: npm run ok ()",
            "mise mise.toml: mise run fine ()",
        ]
    );
}

#[test]
fn symlinked_manifests_and_entries_are_not_followed() {
    let (_dir, root) = folder(&[("scripts/real.cmd", "echo")]);
    crate::platform::make_executable(&root.join("scripts/real.cmd")).unwrap();
    let (_other, elsewhere) = folder(&[
        ("package.json", r#"{"scripts": {"pkg": "x"}}"#),
        ("justfile", "recipe:\n    true\n"),
        ("Makefile", "target:\n\ttrue\n"),
        ("mise.toml", "[tasks.misetask]\nrun = \"x\"\n"),
        ("mise/config.toml", "[tasks.nested]\nrun = \"x\"\n"),
        ("moon.yml", "tasks:\n  moontask:\n    command: x\n"),
        ("tool.cmd", "echo"),
        ("bin/other.cmd", "echo"),
    ]);
    for file in ["tool.cmd", "bin/other.cmd"] {
        crate::platform::make_executable(&elsewhere.join(file)).unwrap();
    }
    // A symlinked manifest, a symlinked folder a manifest sits in, a
    // symlinked entry in scripts/ and a symlinked bin/.
    for (from, to) in [
        ("package.json", "package.json"),
        ("justfile", "justfile"),
        ("Makefile", "Makefile"),
        ("mise.toml", "mise.toml"),
        ("mise", "mise"),
        ("moon.yml", "moon.yml"),
        ("tool.cmd", "scripts/tool.cmd"),
        ("bin", "bin"),
    ] {
        crate::platform::symlink(elsewhere.join(from), root.join(to)).unwrap();
    }
    assert_eq!(
        lines(&root, &scripts(&root)),
        [format!(
            "file scripts/real.cmd: {} ()",
            local("scripts/real.cmd")
        )]
    );
    // Read in place, the same files list every entry: the links are what
    // leave them out.
    assert_eq!(scripts(&elsewhere).len(), 7);
}

#[test]
fn a_name_starting_with_a_dash_is_left_out() {
    // `npm run --foo` or `make --foo` would take it as an option.
    let (_dir, root) = folder(&[
        (
            "package.json",
            r#"{"scripts": {"ok": "x", "--foo": "x", "-x": "x", "a-b": "x"}}"#,
        ),
        (
            "mise.toml",
            "[tasks.fine]\nrun = \"x\"\n[tasks.\"--help\"]\nrun = \"x\"\n",
        ),
    ]);
    assert_eq!(
        lines(&root, &scripts(&root)),
        [
            "package package.json: npm run ok ()",
            "package package.json: npm run a-b ()",
            "mise mise.toml: mise run fine ()",
        ]
    );
}

#[test]
fn a_manifest_over_1_mib_is_not_read() {
    let scripts_json = |pad: usize| format!(r#"{{"scripts": {{"ok": "x"}}}}{}"#, " ".repeat(pad));
    let at_limit = scripts_json(
        usize::try_from(crate::methods::manifest::MAX).unwrap() - scripts_json(0).len(),
    );
    let (_dir, root) = folder(&[("package.json", &at_limit)]);
    assert_eq!(scripts(&root).len(), 1);
    write(&root, "package.json", &format!("{at_limit} "));
    assert_eq!(scripts(&root), Vec::<Value>::new());
}

#[test]
fn a_manifest_that_is_a_fifo_is_skipped_without_waiting() {
    let (_dir, root) = folder(&[("justfile", "recipe:\n    true\n")]);
    // Windows has none; there the test checks only that the rest is read.
    let fifo = crate::platform::make_fifo(&root.join("package.json")).is_ok();
    // Opening a FIFO with no writer waits forever, so a wait is a failure.
    let (send, got) = std::sync::mpsc::channel();
    let at = root.clone();
    std::thread::spawn(move || send.send(lines(&at, &scripts(&at))));
    let got = got
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("project.scripts waited on the FIFO");
    assert_eq!(got, ["just justfile: just recipe ()"], "fifo made: {fifo}");
}
