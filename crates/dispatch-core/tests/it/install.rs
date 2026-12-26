//! The install scripts against a release archive built on disk
//! (`DISPATCH_INSTALL_TARBALL`), never the network. `install.sh` runs where
//! the build is for macOS or Linux, `install.ps1` where it is for Windows.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common::BIN;
use crate::update::{Fixture, TARGET};

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

fn for_windows() -> bool {
    TARGET.contains("windows")
}

/// Run this system's script with `archive`, installing to `bin`.
fn install(archive: &Path, bin: &Path) -> Output {
    let mut cmd = if for_windows() {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script("install.ps1"));
        // Started from PowerShell 7 (as a CI step is), Windows PowerShell
        // would take its module path and find none of its own cmdlets, such
        // as Get-FileHash. A person's Windows PowerShell has its own.
        cmd.env_remove("PSModulePath");
        cmd
    } else {
        let mut cmd = Command::new("sh");
        cmd.arg(script("install.sh"));
        cmd
    };
    for name in crate::common::inherited_dispatch_vars() {
        cmd.env_remove(name);
    }
    cmd.env("DISPATCH_INSTALL_TARBALL", archive)
        .env("DISPATCH_INSTALL_BIN", bin)
        .output()
        .unwrap()
}

fn installed_at(fx: &Fixture) -> PathBuf {
    fx.root
        .path()
        .join("home/.local/bin")
        .join(format!("dispatch-core{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn the_script_installs_a_checked_archive_and_says_how_to_reach_it() {
    let fx = Fixture::new("v99.0.0", &std::fs::read(BIN).unwrap(), None);
    let bin = installed_at(&fx);
    let out = install(&fx.archive, &bin);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("Installed dispatch-core"), "{said}");
    assert!(said.contains("PATH"), "the folder is not on PATH: {said}");
    let mut version = Command::new(&bin);
    for name in crate::common::inherited_dispatch_vars() {
        version.env_remove(name);
    }
    let version = version.arg("--version").output().unwrap();
    assert!(version.status.success());
}

#[test]
fn the_script_installs_nothing_when_the_checksum_is_wrong() {
    let fx = Fixture::new("v99.0.0", b"tampered", Some(&"0".repeat(64)));
    let bin = installed_at(&fx);
    let out = install(&fx.archive, &bin);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("checksum"), "{err}");
    assert!(!bin.exists());
}
