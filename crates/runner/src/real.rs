//! Where a path really is, through the filesystem: a worktree reached
//! through a symlinked folder (`/tmp` on macOS) and the real path an agent
//! names compare equal, and a symlink inside that leads out is out.

use std::path::{Component, Path, PathBuf};

/// `path` as the filesystem resolves it: its longest existing prefix
/// canonicalized, with the rest (which does not exist yet) rejoined as
/// written. `None` when a prefix exists but cannot be resolved: a dangling
/// symlink or a loop, which a write would follow somewhere unknown.
pub fn real(path: &Path) -> Option<PathBuf> {
    let parts: Vec<Component<'_>> = path.components().collect();
    for end in (1..=parts.len()).rev() {
        let prefix: PathBuf = parts[..end].iter().collect();
        match terminals::platform::canonical(&prefix) {
            Ok(mut base) => {
                base.extend(&parts[end..]);
                return Some(base);
            }
            Err(_) if prefix.symlink_metadata().is_ok() => return None,
            Err(_) => {}
        }
    }
    Some(path.to_path_buf())
}

/// `path` (absolute, or relative to `root`) relative to the worktree
/// `root`, both resolved through the filesystem: the path the write
/// really takes. `None` when it leaves `root` through a symlink, and for
/// any path naming `.` or `..`: the kernel resolves `link/..` from the
/// link's target, not by name, so such a path is never taken as inside.
pub fn inside(root: &Path, path: &str) -> Option<String> {
    if path.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    let root = real(root).unwrap_or_else(|| root.to_path_buf());
    let full = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    let resolved = real(&full)?;
    crate::policy::relative(&root, &resolved.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_reached_through_a_symlinked_folder_is_still_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("private/tmp/wt/src")).unwrap();
        terminals::platform::symlink(base.join("private/tmp"), base.join("tmp")).unwrap();
        let via_link = base.join("tmp/wt");
        let real_root = base.join("private/tmp/wt");
        let at = |p: &Path| p.to_str().unwrap().to_owned();

        // The root by its link, the file by its real path, and the reverse;
        // files that do not exist yet, in folders that do not either.
        for (root, file) in [
            (&via_link, real_root.join("HELLO2.md")),
            (&real_root, via_link.join("HELLO2.md")),
            (&via_link, via_link.join("new/deep/x.md")),
        ] {
            assert!(inside(root, &at(&file)).is_some(), "{file:?}");
        }
        assert_eq!(inside(&via_link, "src/a.rs").as_deref(), Some("src/a.rs"));
        // A `.` or `..` anywhere is never inside, even one that would land
        // inside by name.
        assert_eq!(inside(&via_link, &at(&real_root.join("src/../b.md"))), None);
        assert_eq!(inside(&via_link, "./src/a.rs"), None);
        assert_eq!(inside(&via_link, "src/./a.rs"), None);
        assert_eq!(inside(&via_link, "../escape.md"), None);
        assert_eq!(inside(&via_link, &at(&via_link.join("new/../../x"))), None);
        assert_eq!(inside(&via_link, "missing/../../outside"), None);
        assert_eq!(inside(&via_link, "src/../../outside"), None, "`src` exists");
        assert_eq!(inside(&via_link, "missing/../../../../etc/x"), None);
        assert_eq!(inside(&via_link, &at(&base.join("elsewhere.md"))), None);

        // A symlink inside the worktree that leads out is out, dangling or not.
        std::fs::create_dir_all(base.join("outside")).unwrap();
        terminals::platform::symlink(base.join("outside"), real_root.join("out")).unwrap();
        terminals::platform::symlink(base.join("gone/file"), real_root.join("dangle")).unwrap();
        assert_eq!(inside(&via_link, "out/x.md"), None);
        assert_eq!(inside(&via_link, "out/new/deeper.md"), None);
        assert_eq!(
            inside(&via_link, "out/../src/a.rs"),
            None,
            "`..` past a link out"
        );
        assert_eq!(inside(&via_link, "dangle"), None);
        assert_eq!(inside(&via_link, "out/.."), None);

        // A link inside that stays inside counts as the file it reaches.
        terminals::platform::symlink(real_root.join("src"), real_root.join("alias")).unwrap();
        assert_eq!(
            inside(&via_link, "alias/new.rs").as_deref(),
            Some("src/new.rs")
        );
    }
}
