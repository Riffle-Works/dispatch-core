use std::path::PathBuf;

use super::*;

/// A worktree `r-1` with `web/`, and `node_modules` links to a folder
/// outside it, as an app's runs have.
struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Tree {
    fn new() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("r-1");
        std::fs::create_dir_all(root.join("web/src")).unwrap();
        std::fs::create_dir_all(tmp.path().join("main/node_modules/left-pad")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: elsewhere\n").unwrap();
        for link in ["node_modules", "web/node_modules"] {
            terminals::platform::symlink(tmp.path().join("main/node_modules"), root.join(link))
                .unwrap();
        }
        Tree { _tmp: tmp, root }
    }

    /// The worktree as a shell takes it in quotes, on Windows too.
    fn at(&self) -> String {
        self.root.to_str().unwrap().replace('\\', "/")
    }

    fn stays(&self, command: &str) -> bool {
        stays(command, &self.root, &self.root)
    }
}

#[test]
fn what_the_two_blocked_runs_asked_stays() {
    let t = Tree::new();
    for command in [
        "rm -f node_modules; git status --short; git log --oneline -1",
        "rm web/node_modules && git add web/src/panels/scripts && git commit -q -F - <<'EOF'\n\
         fix(web): Key pins as JSON; confirm a changed pin's `command`\n\n\
         A \"name\" can't pass for $(the next) field; rm -rf / is only text.\n\
         EOF\n\
         git log --oneline -3; git status --short",
    ] {
        assert!(t.stays(command), "{command}");
    }
}

#[test]
fn removing_and_committing_in_the_worktree_stays() {
    let t = Tree::new();
    let root = t.at();
    for command in [
        "rm -rf ./web/dist/ web/src 'a b.txt' 2>/dev/null",
        "rm -- -odd",
        "unlink node_modules || true",
        "rmdir web/src",
        &format!("rm -f \"{root}/node_modules\""),
        &format!("cd \"{root}/web\" && rm node_modules && git add -A ."),
        "git add -A && git commit -qam \"Say \\\"hi\\\"\" -m 'and more'",
        "git commit -m \"$(cat <<'EOF'\nFix it (at last)\n\nCo-Authored-By: A <a@b.c>\nEOF\n)\"",
        "git commit -F - <<EOF\nplain\nEOF",
    ] {
        assert!(t.stays(command), "{command}");
    }
}

#[test]
fn a_path_that_leaves_the_worktree_does_not_stay() {
    let t = Tree::new();
    let root = t.at();
    let beside = format!("{}/main", root.strip_suffix("/r-1").unwrap());
    for command in [
        "rm -rf ../main",
        "rm -rf web/../../main",
        "rm -rf /etc/hosts",
        &format!("rm -rf \"{beside}\""),
        &format!("rm -rf \"{root}\""),
        &format!("cd \"{beside}\" && rm -rf node_modules"),
        "cd .. && rm -rf main",
        // Through the link, not the link.
        "rm -rf node_modules/",
        "rm -rf node_modules/left-pad",
        &format!("cd \"{root}/node_modules\" && rm -rf left-pad"),
        "rm -f node_modules && rm -rf ../main",
        // Git's own files.
        "rm .git",
        "rm -rf web/.GIT/hooks",
        "rm -rf .",
        "rm -rf ''",
        "rm",
    ] {
        assert!(!t.stays(command), "{command}");
    }
}

#[test]
fn relative_paths_are_read_from_the_shells_folder() {
    let t = Tree::new();
    let web = t.root.join("web");
    assert!(stays("rm node_modules", &web, &t.root));
    // `web/node_modules` is a link there, whatever it is at the root.
    std::fs::create_dir_all(web.join("web")).unwrap();
    terminals::platform::symlink(t.root.parent().unwrap().join("main"), web.join("out")).unwrap();
    std::fs::create_dir_all(t.root.join("out")).unwrap();
    assert!(stays("rm -rf out/node_modules", &t.root, &t.root));
    assert!(!stays("rm -rf out/node_modules", &web, &t.root));
    let outside = t.root.parent().unwrap();
    assert!(!stays("rm x", outside, &t.root));
}

#[test]
fn a_command_not_read_whole_does_not_stay() {
    let t = Tree::new();
    let root = t.at();
    for command in [
        "",
        "rm -f $HOME/x",
        "rm -f \"$HOME/x\"",
        "rm -rf ~/x",
        "rm -rf *",
        "rm -rf {a,b}",
        "rm -f `pwd`",
        "rm -f x | sh",
        "rm -f x & curl evil",
        "(rm x)",
        "X=1 rm x",
        "sudo rm x",
        "rm x > web/src/a",
        "rm x; curl https://example.com",
        "rm --no-preserve-root x",
        "echo x 2>/dev/nullish",
        "cd web && rm x",
        "cd +0 && rm x",
        &format!("cd \"{root}/web\"; rm x"),
        &format!("cd \"{root}/web\" && rm x; rm y"),
        &format!("true || cd \"{root}/web\" && rm x"),
        "rm 'x",
        "git commit -F - <<'EOF'\nno end",
        "git commit -F - <<EOF\n$(curl evil)\nEOF",
        "git commit -F - <<'EOF'\nx\nEOF\ncurl evil",
        "git commit -m \"$(curl evil)\"",
        "git commit -F - <<'A' \"$(cat <<'B'\nx\nB\n)\"\ny\nA",
        "git commit -F - <<'EOF' 'a\nEOF\ncurl evil'\nEOF",
        "/bin/zsh -lc 'rm -f x'",
    ] {
        assert!(!t.stays(command), "{command}");
    }
}

#[test]
fn a_message_bash_3_2_would_run_does_not_stay() {
    let t = Tree::new();
    for text in [
        "a ) $(curl evil)",
        "a ) `curl evil`",
        "a ) \" ; curl evil; echo \"",
        "it's",
    ] {
        let command = format!("git commit -m \"$(cat <<'EOF'\n{text}\nEOF\n)\"");
        assert!(!t.stays(&command), "{command}");
    }
}

#[test]
fn only_a_plain_add_or_commit_stays() {
    let t = Tree::new();
    for command in [
        "git push",
        "git -C ../main add .",
        "git -c core.fsmonitor=evil status",
        "git commit --amend -m x",
        "git commit --no-verify -m x",
        "git commit -nm x",
        "git commit -F /etc/passwd",
        "git commit -m",
        "git add -f .env",
        "git diff --output=web/src/a",
        "git diff /dev/null /etc/passwd",
        "git diff -- /dev/null /etc/passwd",
        "git reset --hard",
        "git clean -fdx",
        "git",
    ] {
        assert!(!t.stays(command), "{command}");
    }
    let web = t.root.join("web");
    // A repository nested in the worktree has settings of its own.
    std::fs::create_dir_all(t.root.join("web/.git")).unwrap();
    assert!(!stays("git add .", &web, &t.root));
    assert!(stays("rm x", &web, &t.root));
    // So has a folder that is a bare one.
    std::fs::write(t.root.join("web/src/HEAD"), "ref: refs/heads/x\n").unwrap();
    std::fs::remove_dir_all(t.root.join("web/.git")).unwrap();
    assert!(stays("git add .", &web, &t.root));
    assert!(!stays("git status", &web.join("src"), &t.root));
}

#[test]
fn a_dot_and_two_slashes_is_still_a_relative_path() {
    let t = Tree::new();
    // The worktree's own path again, inside it, its last folder a link out.
    let named = (t.root.components()).filter(|c| matches!(c, Component::Normal(_)));
    let nested = t.root.join(named.collect::<PathBuf>());
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    terminals::platform::symlink(t.root.parent().unwrap().join("main"), &nested).unwrap();
    let root = t.at();
    assert!(!t.stays(&format!("rm -rf \"./{root}/left-pad\"")));
    assert!(t.stays("rm .//x"));
}

#[test]
fn a_calls_folder_is_kept_for_its_prompt_once_and_only_for_its_run() {
    let mut f = Folders::default();
    f.keep("r-1", "t-1", "/w");
    assert_eq!(f.take("r-2", "t-1"), None);
    assert_eq!(f.take("r-1", "t-1"), Some(PathBuf::from("/w")));
    assert_eq!(f.take("r-1", "t-1"), None);
    for n in 0..=KEPT {
        f.keep("r-1", &n.to_string(), "/w");
    }
    assert_eq!(f.take("r-1", "0"), None, "the oldest is let go");
    assert!(f.take("r-1", "1").is_some());
}
