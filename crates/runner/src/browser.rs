//! Browser steps against a run's preview: what the agent is asked to
//! write, how the core runs them, and how the screenshots appear in a pull
//! request.
//!
//! The agent writes data, never code: a step list in [`SPEC`]
//! ([`crate::browser_steps`] says what a step may be). The core drives the
//! browser with its own runner (`browser_runner.mjs`, built into the core),
//! started with `node` in a scratch folder with a scrubbed environment: no
//! `DISPATCH_*` tokens, and a temporary `HOME`. Playwright is loaded from the
//! project's own checkout, not the agent's worktree. A failed step fails the
//! check, naming the step. A real image the runner saved is a screenshot
//! ([`crate::shot_file`] says which are).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use terminals::platform::Canonical as _;

use kernel::rpc::RpcError;

use crate::browser_steps::{self, Step};
use crate::git::git;
use crate::model::Shot;
use crate::text::inline;
use crate::verify::Outcome;

/// Where the agent writes its browser steps, in its worktree.
pub const SPEC: &str = ".dispatch/browser.json";
/// The check a browser run is recorded as.
pub const CHECK: &str = "browser";
/// What the check says it ran.
pub const COMMAND: &str = "browser steps in .dispatch/browser.json";
/// The runner, as built into the core.
const RUNNER: &str = include_str!("browser_runner.mjs");
/// How long one whole run of the steps may take.
const RUN_TIMEOUT: Duration = Duration::from_mins(5);
/// The largest step list read.
const MAX_SPEC_BYTES: u64 = 256 * 1024;

/// What the agent is asked in its browser turn.
pub fn prompt(url: &str, title: &str) -> String {
    format!(
        "## Browser check\n\n\
         Your checks passed. A preview of your worktree is running at {url}.\n\n\
         Write the browser steps that show the visible change of this task ({}) to \
         `{SPEC}`: a JSON list, each step one of\n\n\
         - `{{\"goto\": \"/path?query\"}}`: a path on the preview (no scheme or host)\n\
         - `{{\"click\": \"<selector>\"}}`\n\
         - `{{\"fill\": \"<selector>\", \"text\": \"...\"}}`\n\
         - `{{\"press\": \"Enter\"}}`\n\
         - `{{\"waitFor\": \"<selector>\"}}`\n\
         - `{{\"expectText\": \"<selector>\", \"text\": \"...\"}}`\n\
         - `{{\"shot\": \"settings-panel\"}}`: a screenshot, named with letters, digits, \
         `-` and `_`\n\n\
         Selectors are Playwright's. The browser starts at the preview's address and \
         can reach nothing else. The same steps also run against the base branch, so \
         keep screenshot names stable. Do not change the project's code in this turn: \
         if you find a bug, say so in your final message. The core runs the steps once \
         you finish; a step that fails fails the checks.",
        inline(title)
    )
}

/// The step list in `dir`, when [`SPEC`] is a regular file (not a link,
/// nor in a linked folder) inside it, and every step is one the core runs.
pub fn read_steps(dir: &Path) -> Result<Vec<Step>, String> {
    let path = dir.join(SPEC);
    let regular = |p: &Path, folder: bool| {
        std::fs::symlink_metadata(p).is_ok_and(|m| {
            let t = m.file_type();
            if folder { t.is_dir() } else { t.is_file() }
        })
    };
    if std::fs::symlink_metadata(&path).is_err() {
        return Err(format!("the agent wrote no {SPEC}"));
    }
    let folder = path.parent().ok_or("no folder")?;
    if !regular(folder, true) || !regular(&path, false) {
        return Err(format!("{SPEC} is not a regular file in the worktree"));
    }
    let inside = dir
        .canonical()
        .ok()
        .zip(path.canonical().ok())
        .is_some_and(|(root, real)| real.parent() == Some(root.join(".dispatch").as_path()));
    if !inside {
        return Err(format!("{SPEC} is outside the worktree"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_SPEC_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{SPEC}: {e}"))?;
    if bytes.len() as u64 > MAX_SPEC_BYTES {
        return Err(format!("{SPEC} is over {MAX_SPEC_BYTES} bytes"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{SPEC} is not UTF-8"))?;
    browser_steps::parse(&text).map_err(|why| format!("{SPEC}: {why}"))
}

/// The runner's environment, from the core's `vars`: scrubbed
/// ([`crate::clean_env`]) with its home in `home`, and where
/// Playwright's browsers are installed (they live under the real home),
/// found with `exists`.
pub fn node_env(
    vars: impl IntoIterator<Item = (String, String)>,
    home: &Path,
    exists: impl Fn(&Path) -> bool,
) -> Vec<(String, String)> {
    let vars: Vec<(String, String)> = vars.into_iter().collect();
    let get = |k: &str| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let mut out = crate::clean_env::scrubbed(&vars, home);
    let browsers = get("PLAYWRIGHT_BROWSERS_PATH").or_else(|| {
        let real = get("HOME")
            .or_else(|| get("USERPROFILE"))
            .map(PathBuf::from);
        let local = get("LOCALAPPDATA").map(PathBuf::from);
        [
            real.as_ref()
                .map(|h| h.join("Library/Caches/ms-playwright")),
            real.as_ref().map(|h| h.join(".cache/ms-playwright")),
            local.map(|l| l.join("ms-playwright")),
        ]
        .into_iter()
        .flatten()
        .find(|p| exists(p))
        .map(|p| p.to_string_lossy().into_owned())
    });
    if let Some(b) = browsers {
        out.push(("PLAYWRIGHT_BROWSERS_PATH".into(), b));
    }
    out
}

/// The real `node` binary. Version managers put a shim on `PATH` that
/// needs the real home to pick a version, so it is asked once, with the
/// core's own environment (a fixed command, no agent code), where the
/// binary is; the runner then starts that binary with the scrubbed one.
fn node_program() -> PathBuf {
    Command::new("node")
        .args(["-p", "process.execPath"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("node"))
}

fn failed(why: String) -> Outcome {
    Outcome {
        name: CHECK.to_owned(),
        command: COMMAND.to_owned(),
        ok: false,
        code: None,
        timed_out: false,
        output: why,
    }
}

/// Run `steps` against the preview at `url` with the core's runner, saving
/// shots in `shots`. Playwright is loaded from `playwright_from` (the
/// project's checkout); `scratch` holds the runner, its plan and its home,
/// and is emptied first.
pub fn run(
    steps: &[Step],
    url: &str,
    shots: &Path,
    playwright_from: &Path,
    scratch: &Path,
) -> Outcome {
    let home = scratch.join("home");
    let _ = std::fs::remove_dir_all(scratch);
    if let Err(e) = std::fs::create_dir_all(&home).and_then(|()| std::fs::create_dir_all(shots)) {
        return failed(format!("could not make the runner's folders: {e}"));
    }
    let plan = match browser_steps::plan(steps, url, &shots.to_string_lossy()) {
        Ok(mut p) => {
            p["playwrightFrom"] = playwright_from.to_string_lossy().into_owned().into();
            p
        }
        Err(why) => return failed(why),
    };
    let (runner, plan_file) = (
        scratch.join("browser_runner.mjs"),
        scratch.join("plan.json"),
    );
    let wrote =
        std::fs::write(&runner, RUNNER).and_then(|()| std::fs::write(&plan_file, plan.to_string()));
    if let Err(e) = wrote {
        return failed(format!("could not write the runner: {e}"));
    }
    let mut cmd = Command::new(node_program());
    cmd.arg(&runner)
        .arg(&plan_file)
        .current_dir(scratch)
        .env_clear()
        .envs(node_env(std::env::vars(), &home, Path::exists))
        .stderr(Stdio::null());
    let mut o = crate::verify_process::run_command(cmd, CHECK, COMMAND, RUN_TIMEOUT);
    match browser_steps::verdict(&o.output, steps) {
        Ok(()) if o.ok => o.output.clear(),
        Ok(()) => o.output = format!("the browser runner exited {:?}", o.code),
        Err(why) => {
            o.ok = false;
            o.output = why;
        }
    }
    o
}

/// The screenshots section of a pull request's description: each name
/// once, before beside after where both exist. Only shots with a URL show;
/// none when there are none.
pub fn markdown(shots: &[Shot]) -> Option<String> {
    let seen: Vec<&Shot> = shots.iter().filter(|s| s.url.is_some()).collect();
    if seen.is_empty() {
        return None;
    }
    let url = |name: &str, when: &str| {
        seen.iter()
            .find(|s| s.name == name && s.when == when)
            .and_then(|s| s.url.clone())
    };
    let mut names: Vec<&str> = seen.iter().map(|s| s.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let paired = names.iter().any(|n| url(n, "before").is_some());
    let mut out = String::from("\n**Screenshots**\n\n");
    if paired {
        out.push_str("| | Before | After |\n|---|---|---|\n");
    }
    for n in names {
        let img = |u: Option<String>| u.map_or_else(|| "—".to_owned(), |u| format!("![{n}]({u})"));
        if paired {
            let _ = writeln!(
                out,
                "| `{n}` | {} | {} |",
                img(url(n, "before")),
                img(url(n, "after"))
            );
        } else {
            let _ = writeln!(out, "`{n}`\n\n{}\n", img(url(n, "after")));
        }
    }
    Some(out)
}

/// Keep the browser steps out of git: adds them to the repository's `info/exclude` (shared by its worktrees).
pub fn exclude(worktree: &Path) -> Result<(), RpcError> {
    let file = PathBuf::from(git(worktree, &["rev-parse", "--git-path", "info/exclude"])?);
    let file = if file.is_absolute() {
        file
    } else {
        worktree.join(file)
    };
    let had = std::fs::read_to_string(&file).unwrap_or_default();
    let line = format!("/{SPEC}");
    if had.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    let add = format!("{line}\n");
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| RpcError::internal(format!("{}: {e}", dir.display())))?;
    }
    let sep = if had.is_empty() || had.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(&file, format!("{had}{sep}{add}"))
        .map_err(|e| RpcError::internal(format!("{}: {e}", file.display())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(name: &str, when: &str, url: Option<&str>) -> Shot {
        Shot {
            name: name.into(),
            when: when.into(),
            path: format!("/a/{name}"),
            url: url.map(str::to_owned),
        }
    }

    #[test]
    fn the_prompt_names_the_preview_and_the_steps_it_may_use() {
        let p = prompt("http://127.0.0.1:4100/", "Add a\n# heading");
        assert!(p.contains("http://127.0.0.1:4100/"), "{p}");
        assert!(p.contains(SPEC) && p.contains("expectText"), "{p}");
        assert!(p.contains("(Add a # heading)"), "{p}");
    }

    #[test]
    fn screenshots_show_before_beside_after_when_a_base_was_shot() {
        assert_eq!(markdown(&[]), None);
        assert_eq!(markdown(&[shot("a.png", "after", None)]), None);
        let both = markdown(&[
            shot("a.png", "after", Some("https://x/after-a")),
            shot("a.png", "before", Some("https://x/before-a")),
            shot("b.png", "after", Some("https://x/after-b")),
        ])
        .unwrap();
        assert!(both.contains("| | Before | After |"), "{both}");
        assert!(
            both.contains(
                "| `a.png` | ![a.png](https://x/before-a) | ![a.png](https://x/after-a) |"
            ),
            "{both}"
        );
        assert!(
            both.contains("| `b.png` | — | ![b.png](https://x/after-b) |"),
            "{both}"
        );
        let after = markdown(&[shot("a.png", "after", Some("https://x/a"))]).unwrap();
        assert!(!after.contains("Before"), "{after}");
        assert!(after.contains("![a.png](https://x/a)"), "{after}");
    }

    #[test]
    fn a_step_list_that_is_a_link_is_never_read() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(wt.join(".dispatch")).unwrap();
        assert!(read_steps(&wt).unwrap_err().contains("wrote no"));
        let secret = dir.path().join("id_ed25519");
        std::fs::write(&secret, "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        terminals::platform::symlink(&secret, wt.join(SPEC)).unwrap();
        let why = read_steps(&wt).unwrap_err();
        assert!(
            why.contains("not a regular file") && !why.contains("PRIVATE"),
            "{why}"
        );
        // Nor through a linked folder.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("browser.json"), r#"[{"goto":"/"}]"#).unwrap();
        std::fs::remove_dir_all(wt.join(".dispatch")).unwrap();
        terminals::platform::symlink(&elsewhere, wt.join(".dispatch")).unwrap();
        assert!(read_steps(&wt).is_err());
        terminals::platform::remove_link(&wt.join(".dispatch")).unwrap();
        std::fs::create_dir_all(wt.join(".dispatch")).unwrap();
        std::fs::write(wt.join(SPEC), r#"[{"goto":"/a"},{"shot":"a"}]"#).unwrap();
        assert_eq!(read_steps(&wt).unwrap().len(), 2);
        std::fs::write(wt.join(SPEC), r#"[{"goto":"file:///etc/passwd"}]"#).unwrap();
        assert!(
            read_steps(&wt)
                .unwrap_err()
                .contains("not a path on the preview")
        );
    }

    #[test]
    fn the_runner_gets_no_token_and_a_scratch_home() {
        let real = [
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/me"),
            ("DISPATCH_SESSION_TOKEN", "secret"),
            ("DISPATCH_CORE_HOME", "/Users/me/.dispatch"),
            ("GITHUB_TOKEN", "ghp_x"),
            ("AWS_SECRET_ACCESS_KEY", "x"),
            ("LANG", "en_US.UTF-8"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let env = node_env(real, Path::new("/scratch/home"), |p| {
            p == Path::new("/Users/me/Library/Caches/ms-playwright")
        });
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PATH"), Some("/usr/bin"));
        assert_eq!(get("LANG"), Some("en_US.UTF-8"));
        assert_eq!(get("HOME"), Some("/scratch/home"));
        assert_eq!(get("TMPDIR"), Some("/scratch/home"));
        assert_eq!(
            get("PLAYWRIGHT_BROWSERS_PATH").map(Path::new),
            Some(Path::new("/Users/me/Library/Caches/ms-playwright"))
        );
        for gone in [
            "DISPATCH_SESSION_TOKEN",
            "DISPATCH_CORE_HOME",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
        ] {
            assert_eq!(get(gone), None, "{gone}");
        }
    }

    #[test]
    fn the_steps_are_kept_out_of_git_once() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]).unwrap();
        exclude(dir.path()).unwrap();
        exclude(dir.path()).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".git/info/exclude")).unwrap();
        assert_eq!(text.matches("/.dispatch/browser.json").count(), 1, "{text}");
        std::fs::create_dir_all(dir.path().join(".dispatch")).unwrap();
        std::fs::write(dir.path().join(SPEC), "x").unwrap();
        let status = git(dir.path(), &["status", "--porcelain"]).unwrap();
        assert_eq!(status, "", "{status}");
    }
}
