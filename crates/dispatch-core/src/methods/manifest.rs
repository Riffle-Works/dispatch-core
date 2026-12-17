//! Reading a project's manifest files (package.json, justfile, workspace
//! files) safely: the file named, never what a symlink points to, never a
//! FIFO or device that would block, never more than [`MAX`] bytes.

use std::io::Read;
use std::path::Path;

/// The most of a manifest that is read: a larger one is left out.
pub const MAX: u64 = 1 << 20;

/// The text at `path`, opened once without following a symlink (or waiting
/// on a FIFO), then judged by what was opened: a regular file of at most
/// [`MAX`] bytes. A link swapped in after a look is not read through.
pub fn read(path: &Path) -> Option<String> {
    let file = crate::platform::open_no_follow(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX {
        return None;
    }
    let mut text = String::new();
    file.take(MAX).read_to_string(&mut text).ok()?;
    Some(text)
}
