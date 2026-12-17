//! Writing a file beneath a folder without leaving it. Windows has no
//! `openat`, so each folder on the way must be a real folder, and the last
//! one, resolved, must still be inside the root just before the rename.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

/// Write `text` to `root/dirs.../name`, refusing a symlink or junction on
/// the way and a folder that resolves outside `root`.
pub fn write_beneath(root: &Path, dirs: &[&str], name: &str, text: &[u8]) -> io::Result<()> {
    let root = root.canonicalize()?;
    let mut dir = root.clone();
    for part in dirs {
        dir.push(part);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => return Err(io::Error::other("not a real folder")),
            Err(_) => fs::create_dir(&dir)?,
        }
    }
    let tmp = dir.join(super::temp_name(name));
    let wrote = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text))
        .and_then(|()| {
            if dir.canonicalize()?.starts_with(&root) {
                fs::rename(&tmp, dir.join(name))
            } else {
                Err(io::Error::other("the folder left the docs folder"))
            }
        });
    if wrote.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    wrote
}
