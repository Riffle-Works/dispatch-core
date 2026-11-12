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
        match std::fs::canonicalize(&prefix) {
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
/// `root` once both are resolved through the filesystem; `None` when it
/// leaves `root`, by `..` or through a symlink.
pub fn inside(root: &Path, path: &str) -> Option<String> {
    let root = real(root).unwrap_or_else(|| root.to_path_buf());
    let full = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    let full = real(&full)?;
    crate::policy::relative(&root, &full.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_reached_through_a_symlinked_folder_is_still_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("private/tmp/wt/src")).unwrap();
        std::os::unix::fs::symlink(base.join("private/tmp"), base.join("tmp")).unwrap();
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
        assert_eq!(
            inside(&via_link, &at(&real_root.join("src/../b.md"))).as_deref(),
            Some("b.md")
        );

        // `..` still climbs out, through the link or not.
        assert_eq!(inside(&via_link, "../escape.md"), None);
        assert_eq!(inside(&via_link, &at(&via_link.join("new/../../x"))), None);
        assert_eq!(inside(&via_link, &at(&base.join("elsewhere.md"))), None);

        // A symlink inside the worktree that leads out is out, dangling or not.
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), real_root.join("out")).unwrap();
        std::os::unix::fs::symlink(base.join("gone/file"), real_root.join("dangle")).unwrap();
        assert_eq!(inside(&via_link, "out/x.md"), None);
        assert_eq!(inside(&via_link, "dangle"), None);
    }
}
