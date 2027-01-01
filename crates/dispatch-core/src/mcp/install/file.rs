//! Reading an agent's config and replacing it safely: a backup of what was
//! there first, then the new text written beside it and renamed into place,
//! so the file is never half written. A symlinked config (a dotfiles repo)
//! is written through to its target, not replaced by a plain file.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kernel::rpc::RpcError;

fn failed(what: &str, path: &Path, err: &std::io::Error) -> RpcError {
    RpcError::internal(format!("{what} {}: {err}", path.display()))
}

/// The file's text; `None` when there is no file.
pub fn read(path: &Path) -> Result<Option<String>, RpcError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed("read", path, &e)),
    }
}

/// Write `text` to `path`; the backup of the old file, when there was one.
pub fn replace(path: &Path, text: &str) -> Result<Option<PathBuf>, RpcError> {
    let target = if path.is_symlink() {
        terminals::platform::canonical(path).map_err(|e| failed("follow", path, &e))?
    } else {
        path.to_owned()
    };
    let dir = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| failed("create", dir, &e))?;
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let old = std::fs::metadata(&target).ok();
    let backup = if old.is_some() {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let backup = dir.join(format!("{name}.dispatch-backup-{millis}"));
        std::fs::copy(&target, &backup).map_err(|e| failed("back up", &target, &e))?;
        Some(backup)
    } else {
        None
    };

    let temp = dir.join(format!(".{name}.dispatch-{}", std::process::id()));
    let written = std::fs::write(&temp, text)
        .and_then(|()| match &old {
            // Keep the file's mode: `.claude.json` is private.
            Some(meta) => std::fs::set_permissions(&temp, meta.permissions()),
            None => Ok(()),
        })
        .and_then(|()| std::fs::rename(&temp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(failed("write", &target, &e));
    }
    Ok(backup)
}
