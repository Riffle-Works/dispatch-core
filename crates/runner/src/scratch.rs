//! A Claude Code agent's own scratchpad: Claude Code gives each session
//! `/tmp/claude-<uid>/<slug>/<session>/scratchpad`, where `<slug>` is the
//! folder it works in with every character but a letter or digit as `-`.
//! A run may write in the scratchpad its worktree names without asking.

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

/// Whether `path` is in the scratchpad of an agent working in `worktree`,
/// where the filesystem really takes it: a symlink in it that leads out is
/// out.
pub fn mine(worktree: &Path, path: &str) -> bool {
    if !Path::new(path).is_absolute() || path.split('/').any(|p| p == "." || p == "..") {
        return false;
    }
    let mut slugs = vec![slug(worktree)];
    if let Some(real) = crate::real::real(worktree) {
        slugs.push(slug(&real));
    }
    crate::real::real(Path::new(path)).is_some_and(|real| shaped(&slugs, &real))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WT: &str = "/Users/me/.local/share/dispatch/worktrees/r-1";
    const SLUG: &str = "-Users-me--local-share-dispatch-worktrees-r-1";

    #[test]
    fn the_slug_is_the_worktree_with_each_other_character_a_dash() {
        assert_eq!(slug(Path::new(WT)), SLUG);
    }

    #[test]
    fn only_its_own_worktrees_scratchpad_is_mine() {
        let pad = |s: &str| format!("/tmp/claude-501/{s}/0b1c-sess/scratchpad");
        assert!(mine(Path::new(WT), &format!("{}/notes.md", pad(SLUG))));
        assert!(mine(Path::new(WT), &pad(SLUG)));
        let private = format!("/private{}/a/b.txt", pad(SLUG));
        assert!(mine(Path::new(WT), &private));
        // Another worktree's scratchpad, the session folder itself, a
        // folder beside it, and a path that climbs out are not.
        assert!(!mine(Path::new(WT), &format!("{}/x", pad("-w-r-2"))));
        assert!(!mine(
            Path::new(WT),
            &format!("/tmp/claude-501/{SLUG}/0b1c-sess/x")
        ));
        assert!(!mine(
            Path::new(WT),
            &format!("/tmp/claude-me/{SLUG}/s/scratchpad/x")
        ));
        assert!(!mine(Path::new(WT), &format!("{}/../../x", pad(SLUG))));
        assert!(!mine(Path::new(WT), "/etc/hosts"));
        assert!(!mine(Path::new(WT), "scratchpad/x"));
    }

    #[test]
    fn a_symlink_in_the_scratchpad_that_leads_out_is_out() {
        let tmp = tempfile::tempdir().unwrap();
        let away = tmp.path().join("away");
        std::fs::create_dir_all(&away).unwrap();
        let user = format!("/tmp/claude-{}{}", std::process::id(), kernel::now_ms());
        let pad = format!("{user}/{SLUG}/s/scratchpad");
        std::fs::create_dir_all(&pad).unwrap();
        terminals::platform::symlink(&away, format!("{pad}/link")).unwrap();
        let inside = mine(Path::new(WT), &format!("{pad}/plain.txt"));
        let through = mine(Path::new(WT), &format!("{pad}/link/x.txt"));
        std::fs::remove_dir_all(&user).unwrap();
        assert!(inside);
        assert!(!through, "a write through the link lands outside");
    }
}
