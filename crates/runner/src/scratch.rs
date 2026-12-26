//! A Claude Code agent's own scratchpad. Claude Code tells its hooks the
//! session's scratchpad folder (`scratchpad_dir`); a path in that folder is
//! the agent's. When it says none, a path counts only by the long Unix form
//! Claude Code used, `/tmp/claude-<uid>/<slug>/<session>/scratchpad`, where
//! `<slug>` is the folder it works in with every character but a letter or
//! digit as `-`. Its short form, `/tmp/claude-<uid>/s/<number>/scratchpad`,
//! and the Windows one under `%TEMP%\claude`, name no worktree, so only a
//! reported folder lets them through. A run may write in the scratchpad its
//! worktree names without asking.

use std::path::{Component, Path};

/// The folder name Claude Code derives from the folder an agent works in.
pub fn slug(worktree: &Path) -> String {
    worktree
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Whether `path` lies in a scratchpad of a session whose folder's slug is
/// one of `slugs`, by its components alone.
fn shaped(slugs: &[String], path: &Path) -> bool {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(p) => parts.push(p.to_string_lossy()),
            Component::Prefix(_) | Component::CurDir | Component::ParentDir => return false,
        }
    }
    let rest = match parts.as_slice() {
        [first, rest @ ..] if first == "tmp" => rest,
        [first, second, rest @ ..] if first == "private" && second == "tmp" => rest,
        _ => return false,
    };
    let [user, slug, _session, pad, ..] = rest else {
        return false;
    };
    let uid = user.strip_prefix("claude-").unwrap_or_default();
    !uid.is_empty()
        && uid.bytes().all(|b| b.is_ascii_digit())
        && slugs.iter().any(|s| s == slug)
        && pad == "scratchpad"
}

/// Whether `path` names `.` or `..` anywhere: the kernel resolves
/// `link/..` from the link's target, so such a path is never taken as in.
fn climbs(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
}

/// Whether `path` is in the scratchpad of an agent working in `worktree`,
/// where the filesystem really takes it: a symlink in it that leads out is
/// out. `reported` is the folder Claude Code named for the session, which
/// counts only when it is named `scratchpad`.
pub fn mine(worktree: &Path, reported: Option<&Path>, path: &str) -> bool {
    let named = Path::new(path);
    if !named.is_absolute() || climbs(named) || path.split('/').any(|p| p == "..") {
        return false;
    }
    let Some(real) = crate::real::real(named) else {
        return false;
    };
    if let Some(pad) = reported.filter(|p| {
        p.is_absolute() && !climbs(p) && p.file_name().is_some_and(|n| n == "scratchpad")
    }) {
        // The folder itself may not be a link: writes would land wherever
        // it leads. Links above it (macOS's /tmp) are fine.
        let here = pad.parent().and_then(crate::real::real);
        return here.is_some_and(|dir| {
            let own = dir.join("scratchpad");
            crate::real::real(pad).as_ref() == Some(&own) && real.starts_with(&own)
        });
    }
    let mut slugs = vec![slug(worktree)];
    if let Some(real) = crate::real::real(worktree) {
        slugs.push(slug(&real));
    }
    shaped(&slugs, &real)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WT: &str = "/Users/me/.local/share/dispatch/worktrees/r-1";
    const SLUG: &str = "-Users-me--local-share-dispatch-worktrees-r-1";

    fn shape(path: &str) -> bool {
        shaped(&[SLUG.to_owned()], Path::new(path))
    }

    #[test]
    fn the_slug_is_the_worktree_with_each_other_character_a_dash() {
        assert_eq!(slug(Path::new(WT)), SLUG);
    }

    #[test]
    fn only_its_own_worktrees_scratchpad_has_its_shape() {
        let pad = |s: &str| format!("/tmp/claude-501/{s}/0b1c-sess/scratchpad");
        assert!(shape(&format!("{}/notes.md", pad(SLUG))));
        assert!(shape(&pad(SLUG)));
        assert!(shape(&format!("/private{}/a/b.txt", pad(SLUG))));
        // Another worktree's scratchpad, the session folder itself, a
        // folder beside it, a path that climbs out, and the short form,
        // which names no worktree, are not.
        assert!(!shape(&format!("{}/x", pad("-w-r-2"))));
        assert!(!shape(&format!("/tmp/claude-501/{SLUG}/0b1c-sess/x")));
        assert!(!shape(&format!("/tmp/claude-me/{SLUG}/s/scratchpad/x")));
        assert!(!shape(&format!("{}/../../x", pad(SLUG))));
        assert!(!shape("/tmp/claude-501/s/506000599536/scratchpad/x"));
        assert!(!shape("/etc/hosts"));
        assert!(!shape("scratchpad/x"));
    }

    #[test]
    fn the_scratchpad_claude_code_reports_is_mine_wherever_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let pad = tmp
            .path()
            .join("claude")
            .join("s")
            .join("1")
            .join("scratchpad");
        std::fs::create_dir_all(&pad).unwrap();
        let at = |p: &Path| p.to_str().unwrap().to_owned();
        let wt = tmp.path().join("wt");
        assert!(mine(&wt, Some(&pad), &at(&pad.join("notes.md"))));
        assert!(mine(
            &wt,
            Some(&pad),
            &at(&pad.join("new").join("deep.txt"))
        ));
        assert!(mine(&wt, Some(&pad), &at(&pad)));
        // Beside it, above it, a path that climbs out by name, and a
        // relative one are not.
        assert!(!mine(
            &wt,
            Some(&pad),
            &at(&tmp.path().join("claude").join("x"))
        ));
        assert!(!mine(&wt, Some(&pad), &at(&pad.join("..").join("x"))));
        assert!(!mine(&wt, Some(&pad), "notes.md"));
        // A reported folder not named like a scratchpad is no scratchpad.
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        assert!(!mine(&wt, Some(&home), &at(&home.join("x"))));
    }

    #[test]
    fn a_symlink_in_the_scratchpad_that_leads_out_is_out() {
        let tmp = tempfile::tempdir().unwrap();
        let away = tmp.path().join("away");
        std::fs::create_dir_all(&away).unwrap();
        let pad = tmp.path().join("s").join("1").join("scratchpad");
        std::fs::create_dir_all(&pad).unwrap();
        terminals::platform::symlink(&away, pad.join("link")).unwrap();
        let wt = tmp.path().join("wt");
        let at = |p: &Path| p.to_str().unwrap().to_owned();
        assert!(mine(&wt, Some(&pad), &at(&pad.join("plain.txt"))));
        assert!(
            !mine(&wt, Some(&pad), &at(&pad.join("link").join("x.txt"))),
            "a write through the link lands outside"
        );
    }

    #[test]
    fn a_scratchpad_that_is_itself_a_symlink_is_no_scratchpad() {
        let tmp = tempfile::tempdir().unwrap();
        let away = tmp.path().join("away");
        std::fs::create_dir_all(&away).unwrap();
        let session = tmp.path().join("s").join("1");
        std::fs::create_dir_all(&session).unwrap();
        let pad = session.join("scratchpad");
        terminals::platform::symlink(&away, &pad).unwrap();
        let wt = tmp.path().join("wt");
        let file = pad.join("x.txt").to_str().unwrap().to_owned();
        assert!(!mine(&wt, Some(&pad), &file));
    }
}
