//! `dispatch-core update`: move this program to the newest release, then
//! restart the session's core if one runs. Terminals outlive the core, so
//! the agents in them keep running across the restart.
//!
//! A CLI command, not an API method: it replaces the binary the core runs
//! from, which is no business of a client of that core.

mod decide;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::json;

use crate::output::Output;
use crate::paths::Paths;
use crate::{client, platform};

use decide::{Plan, Release};

/// Where releases are listed. `DISPATCH_UPDATE_URL` replaces it (a
/// `file://` URL in the tests); downloads go wherever the list points.
const RELEASES: &str = "https://api.github.com/repos/wsoule/dispatch-core/releases?per_page=30";
pub const SOURCE_ENV: &str = "DISPATCH_UPDATE_URL";
/// The target this binary was built for, as the release names its files.
pub const TARGET: &str = env!("DISPATCH_TARGET");
/// The largest download read: well above a release archive.
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;

/// `update` (or `update --check`, which changes nothing).
pub fn run(check_only: bool, out: Output) -> Result<(), RpcError> {
    let exe = this_program()?;
    let source = std::env::var(SOURCE_ENV).unwrap_or_else(|_| RELEASES.to_owned());
    let list: serde_json::Value = serde_json::from_slice(&fetch(&source)?)
        .map_err(|err| unavailable(&source, &format!("the release list is not JSON: {err}")))?;
    let all = decide::releases(&list);
    let current = kernel::VERSION;
    let release = match decide::plan(current, decide::newest(&all)) {
        Plan::Current => {
            out.text(
                &format!("dispatch-core {current} is up to date."),
                &json!({ "current": current, "newer": null, "updated": false }),
            );
            return Ok(());
        }
        Plan::Newer(release) => release,
    };
    if check_only {
        out.text(
            &format!(
                "dispatch-core {} is out; this is {current}. Run `dispatch-core update`.",
                release.tag
            ),
            &json!({ "current": current, "newer": release.tag, "updated": false }),
        );
        return Ok(());
    }
    if decide::in_app_bundle(&exe) {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!("{} is inside the Dispatch app", exe.display()),
        )
        .hint("Update the app instead; it carries its own core."));
    }
    let paths = Paths::from_env()?;
    let core_ran = client::Client::connect(&paths).is_ok();
    install(&exe, &release)?;
    if core_ran {
        restart(&exe)?;
    }
    let restarted = if core_ran {
        " The core restarted; terminals kept running."
    } else {
        ""
    };
    out.text(
        &format!(
            "Updated {} from {current} to {}.{restarted}",
            exe.display(),
            release.tag
        ),
        &json!({ "current": current, "newer": release.tag, "updated": true,
                 "restarted": core_ran, "path": exe }),
    );
    Ok(())
}

/// The file this process runs from, with symlinks resolved, so an update
/// replaces the real file and not a link to it.
fn this_program() -> Result<PathBuf, RpcError> {
    let exe = std::env::current_exe()
        .map_err(|err| RpcError::internal(format!("find this program: {err}")))?;
    Ok(std::fs::canonicalize(&exe).unwrap_or(exe))
}

/// Download, check and unpack this target's build, then put it in place.
fn install(exe: &Path, release: &Release) -> Result<(), RpcError> {
    let (archive_url, sha_url) = decide::pick_asset(release, TARGET).ok_or_else(|| {
        RpcError::not_found(format!("release {} has no build for {TARGET}", release.tag))
    })?;
    let archive_name = decide::archive_name(&release.tag, TARGET);
    let archive = fetch(&archive_url)?;
    let sha_text = String::from_utf8_lossy(&fetch(&sha_url)?).into_owned();
    let expected = decide::expected_digest(&sha_text, &archive_name).ok_or_else(|| {
        unavailable(
            &sha_url,
            &format!("it gives no checksum for {archive_name}"),
        )
    })?;
    let actual = decide::digest(&archive);
    if actual != expected {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            format!(
                "{archive_name} has checksum {actual}, but the release says {expected}; \
                 nothing was changed"
            ),
        ));
    }
    // Unpacked beside the program, so the last step is a rename on one disk.
    let dir = exe
        .parent()
        .ok_or_else(|| RpcError::internal(format!("{} has no folder", exe.display())))?;
    let scratch = dir.join(format!(".dispatch-core-update-{}", std::process::id()));
    let result = unpack_and_replace(&scratch, &archive_name, &archive, exe);
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn unpack_and_replace(
    scratch: &Path,
    archive_name: &str,
    archive: &[u8],
    exe: &Path,
) -> Result<(), RpcError> {
    let io = |what: &str, path: &Path, err: std::io::Error| {
        RpcError::internal(format!("{what} {}: {err}", path.display()))
            .hint("Check that you may write to the folder this program is in.")
    };
    std::fs::create_dir_all(scratch).map_err(|e| io("create", scratch, e))?;
    let file = scratch.join(archive_name);
    std::fs::write(&file, archive).map_err(|e| io("write", &file, e))?;
    // `tar` unpacks both kinds: GNU and BSD tar read `.tar.gz`, and the
    // `tar` that ships with Windows (bsdtar) reads `.zip`.
    let status = Command::new("tar")
        .arg("-xf")
        .arg(&file)
        .arg("-C")
        .arg(scratch)
        .status()
        .map_err(|err| RpcError::internal(format!("run tar: {err}")))?;
    if !status.success() {
        return Err(RpcError::internal(format!(
            "tar could not unpack {archive_name} ({status})"
        )));
    }
    let folder = archive_name
        .strip_suffix(".tar.gz")
        .or_else(|| archive_name.strip_suffix(".zip"))
        .unwrap_or(archive_name);
    let new = scratch
        .join(folder)
        .join(format!("dispatch-core{}", std::env::consts::EXE_SUFFIX));
    if !new.is_file() {
        return Err(RpcError::internal(format!(
            "{archive_name} holds no {}",
            new.display()
        )));
    }
    platform::replace_executable(&new, exe).map_err(|e| io("replace", exe, e))
}

/// Restart the session's core with the new program. Run from the file just
/// written: this process still runs the old one.
fn restart(exe: &Path) -> Result<(), RpcError> {
    let status = Command::new(exe)
        .args(["core", "restart"])
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|err| RpcError::internal(format!("run the new {}: {err}", exe.display())))?;
    if status.success() {
        Ok(())
    } else {
        Err(
            RpcError::internal("the new program could not restart the core")
                .hint("Run `dispatch-core core restart`; read `dispatch-core core logs`."),
        )
    }
}

fn unavailable(source: &str, why: &str) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("read {source}: {why}"))
}

/// The bytes at `url`: a `file://` path, or an HTTP(S) download.
fn fetch(url: &str) -> Result<Vec<u8>, RpcError> {
    if let Some(path) = decide::file_url_path(url) {
        return std::fs::read(&path).map_err(|err| unavailable(url, &err.to_string()));
    }
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut res = agent
        .get(url)
        .call()
        .map_err(|err| unavailable(url, &err.to_string()))?;
    if !res.status().is_success() {
        return Err(unavailable(url, &format!("answered {}", res.status())));
    }
    res.body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD)
        .read_to_vec()
        .map_err(|err| unavailable(url, &err.to_string()))
}
