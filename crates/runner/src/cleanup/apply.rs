//! Planning a clean over worktrees and carrying it out: one `Item` per
//! worktree, saying what happens to it (or would, in a dry run) and why.

use std::path::Path;
use std::time::SystemTime;

use schemars::JsonSchema;
use serde::Serialize;

use super::nested;
use super::rules::{Commits, Origin, Verdict, decide};
use super::scan::{look, read_git, size};
use super::settings::Settings;
use super::targets::Target;

/// What a clean does, or would do, to one worktree.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub path: String,
    pub origin: Origin,
    /// The project's id.
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The run that made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// `remove` (the worktree), `prune` (its build output) or `keep`.
    pub action: String,
    pub why: String,
    /// Kept only because work in it would be lost: worth a look.
    pub flagged: bool,
    /// The bytes that go (apparent size; files sharing blocks with others
    /// free less). 0 for `keep`.
    pub bytes: u64,
    /// For `prune`: the build folders deleted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<String>,
    /// Hours since the last change seen to it.
    pub idle_hours: i64,
    /// Set when acting on it failed: what went wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What `worktrees.clean` did, or in a dry run would do.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Cleaned {
    pub dry_run: bool,
    pub items: Vec<Item>,
    /// Paths of `only` that are no worktree of a project on this machine.
    pub not_found: Vec<String>,
    /// The bytes removed and pruned items free (or would).
    pub freed_bytes: u64,
}

/// Decide every target, measure what would go, and, unless `dry_run`, do
/// it. `explicit` is a person asking (see [`decide`]); `only` limits the
/// clean to those paths (a dry run's confirmed list).
pub fn clean(
    targets: &[Target],
    settings: &Settings,
    explicit: bool,
    dry_run: bool,
    only: Option<&[String]>,
) -> Cleaned {
    let now = SystemTime::now();
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let is = |t: &Target, p: &str| real(&t.found.path) == real(Path::new(p));
    let chosen: Vec<&Target> = targets
        .iter()
        .filter(|t| only.is_none_or(|o| o.iter().any(|p| is(t, p))))
        .collect();
    let not_found = only
        .unwrap_or_default()
        .iter()
        .filter(|p| !chosen.iter().any(|t| is(t, p)))
        .cloned()
        .collect();
    let items = parallel(&chosen, |t| one(t, settings, explicit, dry_run, now));
    let freed_bytes = items
        .iter()
        .filter(|i| i.action != "keep" && i.error.is_none())
        .map(|i| i.bytes)
        .sum();
    Cleaned {
        dry_run,
        items,
        not_found,
        freed_bytes,
    }
}

fn one(t: &Target, settings: &Settings, explicit: bool, dry_run: bool, now: SystemTime) -> Item {
    let looked = look(&t.found, t.origin, t.run.as_ref().map(|r| r.1), now);
    let verdict = decide(settings, &looked.facts, explicit);
    let mut item = Item {
        path: t.found.path.to_string_lossy().into_owned(),
        origin: t.origin,
        project: t.found.project.clone(),
        branch: t.found.branch.clone(),
        run: t.run.as_ref().map(|r| r.0.clone()),
        action: "keep".into(),
        why: String::new(),
        flagged: false,
        bytes: 0,
        dirs: Vec::new(),
        idle_hours: looked.facts.idle_ms / (60 * 60 * 1000),
        error: None,
    };
    match verdict {
        Verdict::Keep { why, flag } => {
            item.why = why;
            item.flagged = flag;
        }
        Verdict::Prune(why) => {
            item.action = "prune".into();
            item.why = why;
            item.bytes = looked.builds.iter().map(|d| size(d)).sum();
            item.dirs = looked
                .builds
                .iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect();
            if !dry_run {
                item.error = prune(&looked.builds).err();
            }
        }
        Verdict::Remove(why) => {
            item.action = "remove".into();
            item.why = why;
            item.bytes = size(&t.found.path);
            if !dry_run {
                item.error = remove(t, looked.facts.commits == Commits::Merged).err();
            }
        }
    }
    item
}

/// Delete build folders. Each was found inside the worktree and is ignored
/// by git, so no source goes with it.
fn prune(dirs: &[std::path::PathBuf]) -> Result<(), String> {
    for d in dirs {
        std::fs::remove_dir_all(d).map_err(|e| format!("delete {}: {e}", d.display()))?;
    }
    Ok(())
}

/// Remove a linked worktree with git, which refuses one that has changes,
/// and its branch when git agrees it is merged (`branch -d`). Never the main
/// checkout, nor anything holding it. One holding another repository git
/// removes only when forced, so git's check is made here first, now: sizing
/// it took a while.
fn remove(t: &Target, merged: bool) -> Result<(), String> {
    let (path, repo) = (&t.found.path, &t.found.repo);
    if path == repo || repo.starts_with(path) {
        return Err("refused: that is the project's own checkout".into());
    }
    let shown = path.to_string_lossy();
    let inside = nested::look(path);
    let mut args = vec!["worktree", "remove"];
    if inside.any {
        if read_git(path, &["status", "--porcelain"]).is_none_or(|s| !s.is_empty()) {
            return Err("refused: it has uncommitted changes".into());
        }
        args.push("--force");
    }
    if let Some(unsaved) = inside.unsaved {
        return Err(format!("refused: {unsaved}"));
    }
    args.push(&shown);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("run git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    if merged && let Some(branch) = &t.found.branch {
        let _ = read_git(repo, &["branch", "-d", branch]);
    }
    Ok(())
}

/// Map `f` over `items` on a few threads, keeping their order: measuring
/// many worktrees one after another is slow.
pub(crate) fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = std::thread::available_parallelism()
        .map_or(2, std::num::NonZero::get)
        .clamp(1, 4);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, R)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        mine.push((i, f(item)));
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::scan::Found;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// Work that appears after the clean decided, before it removes.
    #[test]
    fn a_forced_removal_checks_for_unsaved_work_once_more() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt) = (tmp.path().join("repo"), tmp.path().join("wt"));
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let shown = wt.to_string_lossy().into_owned();
        git(&repo, &["worktree", "add", "-q", "-b", "r-1", &shown]);
        let from = repo.to_string_lossy().into_owned();
        git(&wt, &["clone", "-q", &from, "lib"]);
        git(&wt, &["add", "-A"]);
        git(&wt, &["commit", "-q", "-m", "work"]);
        let target = Target {
            found: Found {
                path: wt.clone(),
                repo,
                project: "p-1".into(),
                branch: Some("r-1".into()),
                locked: false,
            },
            origin: Origin::Run,
            run: None,
        };

        std::fs::write(wt.join("late.txt"), "x").unwrap();
        let err = remove(&target, false).unwrap_err();
        assert_eq!(err, "refused: it has uncommitted changes");
        std::fs::remove_file(wt.join("late.txt")).unwrap();

        git(
            &wt.join("lib"),
            &["commit", "-q", "--allow-empty", "-m", "late"],
        );
        git(&wt, &["commit", "-q", "-am", "point at it"]);
        let err = remove(&target, false).unwrap_err();
        assert_eq!(err, "refused: `lib` inside it has commits on no remote");
        assert!(wt.exists());

        git(
            &wt.join("lib"),
            &["push", "-q", "origin", "HEAD:refs/heads/late"],
        );
        remove(&target, false).unwrap();
        assert!(!wt.exists());
    }
}
