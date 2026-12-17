//! Writing a file beneath a folder through directory handles, so no symlink
//! on the way, swapped in at any moment, can lead the write outside it.

use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::OwnedFd;
use std::path::Path;

use nix::errno::Errno;
use nix::fcntl::{OFlag, open, openat, renameat};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};

fn dir_flags() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}

/// Open `name` in `dir` as a folder, made when missing; a symlink there is
/// refused, not followed.
fn step(dir: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    match openat(dir, name, dir_flags(), Mode::empty()) {
        Err(Errno::ENOENT) => {
            match mkdirat(dir, name, Mode::from_bits_truncate(0o755)) {
                Ok(()) | Err(Errno::EEXIST) => {}
                Err(e) => return Err(e.into()),
            }
            Ok(openat(dir, name, dir_flags(), Mode::empty())?)
        }
        other => Ok(other?),
    }
}

/// Write `text` to `root/dirs.../name`. The root is opened once; each folder
/// below it is opened from the one above without following symlinks; the
/// text goes to a fresh file in the last folder, renamed over `name` there.
pub fn write_beneath(root: &Path, dirs: &[&str], name: &str, text: &[u8]) -> io::Result<()> {
    let mut dir = open(root, dir_flags(), Mode::empty())?;
    for part in dirs {
        dir = step(&dir, part)?;
    }
    let tmp = super::temp_name(name);
    let fd = openat(
        &dir,
        tmp.as_str(),
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o644),
    )?;
    let wrote = File::from(fd)
        .write_all(text)
        .and_then(|()| Ok(renameat(&dir, tmp.as_str(), &dir, name)?));
    if wrote.is_err() {
        let _ = unlinkat(&dir, tmp.as_str(), UnlinkatFlags::NoRemoveDir);
    }
    wrote
}
