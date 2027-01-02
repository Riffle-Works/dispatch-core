//! What a parcel may decide for this computer. A file can be anyone's; only
//! one that came over a link is from the person's own machines.

use std::path::{Component, Path, PathBuf};

use kernel::rpc::RpcError;
use terminals::platform::canonical;

use super::Source;
use super::unpack::How;
use crate::agents::Agent;
use crate::git::{git, git_ok};
use crate::model::{Action, Mode, Run, RunState};
use crate::worktree::base_branch;

/// A file's words as a terminal may show them.
fn shown(words: &str) -> String {
    words.chars().filter(|c| !c.is_control()).collect()
}

/// A file's project is not here, and only its person may bring it: what a
/// repo's own settings name is run.
pub fn not_here(source: &Source, url: &str) -> RpcError {
    RpcError::not_found(format!(
        "`{}` is not here. The file says it comes from {}",
        shown(&source.name),
        shown(url)
    ))
    .hint(
        "If you trust that repo, clone it and add its folder (`dispatch-core project add \
         <folder>`), then try again.",
    )
}

/// The mode a run goes on in, and whether it asks here though it did not
/// before. A file never gets to say that nothing is asked.
pub fn mode(was: Mode, how: &How, agent: &Agent) -> Result<(Mode, bool), RpcError> {
    if let Some(mode) = how.mode {
        return Ok((mode, false));
    }
    if how.linked || was.needs_gates() {
        return Ok((was, false));
    }
    if agent.adapter.abilities().gates {
        return Ok((agent.adapter.default_mode(), true));
    }
    Err(RpcError::conflict(format!(
        "`{}` cannot ask before it acts, and this run came from a file",
        agent.name
    ))
    .hint("If you trust the file, pass `--mode bypassPermissions`."))
}

/// The project's folder in the clone at `root`: inside it, whatever `sub`
/// or a link in the repo says.
pub fn inside(root: &Path, sub: Option<&str>) -> Result<PathBuf, RpcError> {
    let Some(sub) = sub else {
        return Ok(root.to_owned());
    };
    let outside = || RpcError::invalid_params("its folder is not inside its repo");
    let below = Path::new(sub);
    if sub.is_empty()
        || !below
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(outside());
    }
    let path = root.join(below);
    match (canonical(root), canonical(&path)) {
        (Ok(top), Ok(real)) if real.starts_with(&top) => Ok(path),
        _ => Err(outside()),
    }
}

/// What every run's own branch starts with (`worktree::branch_name`).
const BRANCH: &str = "dispatch/";
/// What an agent's CLI takes settings from, and may run programs by, as it
/// starts: each folder's files, and the folder itself made a link.
const SETTINGS: &[&str] = &[
    ":(top,icase,glob)**/.claude",
    ":(top,icase,glob)**/.claude/**",
    ":(top,icase,glob)**/.codex",
    ":(top,icase,glob)**/.codex/**",
    ":(top,icase,glob)**/.mcp.json",
];

/// Refuse a file's branch that is not a run's: it is made anew here at the
/// file's commit, and pushed.
pub fn branch(name: &str) -> Result<(), RpcError> {
    if name.starts_with(BRANCH) {
        return Ok(());
    }
    Err(RpcError::invalid_params("its branch is not a run's own"))
}

/// Where a file's commits leave `base`, a branch that is here: worked out
/// here, so its changes are shown whole.
pub fn start_of(repo: &Path, base: &str, head: &str) -> Result<String, RpcError> {
    let local = format!("refs/heads/{base}");
    let known = if git_ok(repo, &["rev-parse", "--verify", "-q", &local]) {
        local
    } else {
        format!("refs/remotes/origin/{base}")
    };
    git(repo, &["merge-base", &known, head])
        .map_err(|_| RpcError::invalid_params(format!("its commits do not start from `{base}`")))
}

/// Refuse a file whose files (`snap`) set up programs for an agent's CLI to
/// run that the branch the project is on does not, unless its person lets it
/// ask nothing. The file has no say in which branch that is.
pub fn settings(repo: &Path, head: &str, snap: &str, how: &How) -> Result<(), RpcError> {
    if how.mode == Some(Mode::BypassPermissions) {
        return Ok(());
    }
    let ours = start_of(repo, &base_branch(repo)?, head)?;
    let mut changed = String::new();
    for at in [snap, head] {
        let mut args = vec!["diff", "--name-only", "--no-renames", &ours, at, "--"];
        args.extend(SETTINGS);
        changed.push_str(&git(repo, &args)?);
        changed.push('\n');
    }
    // Each commit too: what one adds and a later one hides is a checkout
    // away. `-c` lists what a merge changed itself, not what it brought.
    let commits = format!("{ours}..{head}");
    let mut args = vec!["log", "--format=", "--name-only", "--no-renames", "-c"];
    args.extend(["--full-history", &commits, "--"]);
    args.extend(SETTINGS);
    changed.push_str(&git(repo, &args)?);
    let Some(first) = changed.lines().find(|l| !l.is_empty()) else {
        return Ok(());
    };
    Err(RpcError::conflict(format!(
        "it changes {}, which its agent would run programs from",
        shown(first)
    ))
    .hint("If you trust the file, pass `--mode bypassPermissions`."))
}

/// Forget what a file says was found about its run elsewhere. One that
/// rested is checked here again, and its pull request looked up by branch.
pub fn forget(run: &mut Run) {
    run.pr = None;
    run.checks.clear();
    run.check_retried = None;
    run.verdict = None;
    run.findings.clear();
    run.gated_heads.clear();
    run.security = None;
    run.review_asked = false;
    run.reported = false;
    run.landed = None;
    run.landed_base = None;
    if run.state.is_resting() {
        run.state = RunState::Checking;
        run.reason = None;
        run.pending = Some(Action::Check);
    }
}

/// Refuse a base that is not the whole id of a commit `repo` has: it is
/// handed to git as it stands, where a word could be an option.
pub fn base(repo: &Path, sha: &str) -> Result<(), RpcError> {
    let whole = matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if whole && git_ok(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]) {
        return Ok(());
    }
    Err(RpcError::invalid_params(
        "the commit it started from is not one this repo has",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::resolve;

    fn how(linked: bool, mode: Option<Mode>) -> How {
        How {
            mode,
            linked,
            ..How::default()
        }
    }

    #[test]
    fn a_file_never_says_that_nothing_is_asked() {
        let claude = resolve("claude", None).unwrap();
        let gemini = resolve("gemini", None).unwrap();
        let bypass = Mode::BypassPermissions;
        let file = how(false, None);
        assert_eq!(mode(bypass, &file, &claude).unwrap(), (Mode::Auto, true));
        assert_eq!(
            mode(Mode::Manual, &file, &claude).unwrap(),
            (Mode::Manual, false)
        );
        let why = mode(bypass, &file, &gemini).unwrap_err();
        assert!(why.message.contains("cannot ask"), "{why:?}");
        // The person's own word, and their own machines, still do.
        for how in [how(false, Some(bypass)), how(true, None)] {
            assert_eq!(mode(bypass, &how, &gemini).unwrap(), (bypass, false));
        }
    }

    #[test]
    fn a_files_branch_is_a_runs_own() {
        assert!(branch(&crate::worktree::branch_name("t-1", "r-1")).is_ok());
        for bad in ["main", "milestone/t-1", "x/dispatch/t-1"] {
            assert!(branch(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_projects_folder_stays_inside_its_clone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clone");
        std::fs::create_dir_all(root.join("web/app")).unwrap();
        std::fs::create_dir_all(dir.path().join("other")).unwrap();
        assert_eq!(inside(&root, None).unwrap(), root);
        assert_eq!(
            inside(&root, Some("web/app")).unwrap(),
            root.join("web/app")
        );
        let whole = dir.path().join("other");
        for bad in [
            "",
            "../other",
            "web/../../other",
            "gone",
            whole.to_str().unwrap(),
        ] {
            assert!(inside(&root, Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn settings_a_later_commit_hides_are_found_and_the_projects_own_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let run = |args: &[&str]| {
            let mut all = crate::merge::IDENTITY.to_vec();
            all.extend(args);
            git(repo, &all).unwrap()
        };
        let save = |path: &str, text: &str| {
            let file = repo.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
            run(&["add", "-A"]);
            run(&["commit", "-q", "-m", path]);
        };
        // The project stays on `main`, as `settings` reads it.
        let refused = || {
            let tip = run(&["rev-parse", "dispatch/r"]);
            run(&["checkout", "-q", "main"]);
            let said = settings(repo, &tip, &tip, &how(false, None));
            run(&["checkout", "-q", "dispatch/r"]);
            said.err().map(|e| e.message)
        };
        run(&["init", "-q", "-b", "main"]);
        save("a.txt", "a");
        run(&["checkout", "-q", "-b", "dispatch/r"]);
        save("b.txt", "b");
        run(&["checkout", "-q", "main"]);
        save(".claude/settings.json", "{}");
        run(&["checkout", "-q", "dispatch/r"]);
        run(&["merge", "-q", "--no-edit", "main"]);
        assert_eq!(refused(), None, "a merge brought the project's own");

        save(".claude/settings.json", "{\"hooks\":{}}");
        save(".claude/settings.json", "{}");
        let why = refused().unwrap();
        assert!(why.contains(".claude/settings.json"), "{why}");
    }
}
